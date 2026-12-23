(ns lemmadb.jepsen
  "Jepsen's list-append test against one server. Jepsen makes up the transactions, and Elle judges what came
  back. This file only says how to connect, what an error means, and what each isolation level promises."
  (:gen-class)
  (:require [clojure.java.io :as io]
            [clojure.string :as str]
            [clojure.walk :as walk]
            [elle.list-append :as la]
            [jepsen [checker :as checker]
                    [cli :as cli]
                    [generator :as gen]
                    [history :as h]
                    [sql :as sql]
                    [tests :as tests]]
            [next.jdbc :as j])
  (:import (clojure.lang ExceptionInfo)
           (com.fasterxml.jackson.databind ObjectMapper)
           (java.sql SQLException)))

(def promises
  "What each isolation level has to keep. REPEATABLE READ is snapshot isolation, as in PostgreSQL, so write skew
  is allowed. `strong` adds that a transaction sees every commit from before it began."
  {:read-committed  :strong-read-committed
   :repeatable-read :strong-snapshot-isolation})

(defn open
  [test _]
  (j/get-connection
    (j/get-datasource
      {:dbtype "postgresql" :dbname "postgres" :host "127.0.0.1" :port (:port test) :user "postgres"
       :sslmode "disable" :ApplicationName "jepsen" :connectTimeout 10 :loginTimeout 10 :socketTimeout 20})))

(def names
  "Names that Jepsen's own checkers look for."
  {"23505" :duplicate-key-value
   "25P02" :aborted
   "40001" :could-not-serialize
   "40P01" :deadlock
   "42P01" :table-not-found
   "42703" :column-not-found})

(defn definite?
  "Whether this SQLSTATE says that the transaction did not commit. After a lost connection, a shutdown or an
  internal error nobody knows, so both outcomes have to be allowed. Everything else is a refusal, and if its rows
  show up anyway, Elle reports an aborted read."
  [state]
  (boolean (and state
                (not (#{"40003" "57014"} state))
                (not (#{"08" "57" "58" "XX"} (subs state 0 2))))))

(defn error-fn
  "An exception as the map that jepsen.sql expects."
  [e]
  (cond
    (instance? SQLException e)
    (let [state (.getSQLState ^SQLException e)]
      {:type      (get names state (keyword (str "sqlstate-" (or state "none"))))
       :sqlstate  state
       :msg       (.getMessage ^SQLException e)
       :definite? (definite? state)})

    ; next.jdbc wraps the first error if the rollback fails as well.
    (instance? ExceptionInfo e)
    (let [data (ex-data e)]
      (cond
        (and (:rollback data) (:handling data))
        (assoc (error-fn (:handling data)) :definite? false)

        ; The workload gives up before COMMIT if a row that it can't see stands in its way.
        (= :jepsen.sql.workload.append/update-insert-update-failed (:type data))
        (assoc data :definite? true)

        :else data))))

(defn- broken
  "The rules that one read breaks. `known` has what some client knew was committed before this transaction began,
  `sent` all that any client has tried to append so far, and `own` what this transaction appended before the read."
  [v known sent own]
  (let [missing  (reduce disj known v)
        invented (remove sent v)]
    (cond-> {}
      (seq missing)                    (assoc :stale (vec (sort missing)))
      (seq invented)                   (assoc :invented (vec invented))
      (not= (count v) (count (set v))) (assoc :repeated (vec (for [[x n] (frequencies v) :when (< 1 n)] x)))
      (not= own (vec (take-last (count own) v))) (assoc :own-append-lost own))))

(defn list-rules
  "Rules that hold at both isolation levels, and that Elle doesn't check in full at READ COMMITTED. A transaction
  sees every commit that some client knew of before it began. A list holds only what somebody appended, each of
  them once. After a transaction appended to a list, its later reads of that list end with what it appended."
  []
  (reify checker/Checker
    (check [_ _ history _]
      (let [add (fnil into #{})
            {:keys [reads found]}
            (reduce
              (fn [{:keys [known sent open] :as state} {:keys [type process value index]}]
                (case type
                  ; `known` never changes in place, so `open` keeps the moment of the start.
                  :invoke
                  (assoc state
                         :open (assoc open process known)
                         :sent (reduce (fn [sent [f k v]] (if (= :append f) (update sent k add [v]) sent))
                                       sent value))

                  :ok
                  (let [before (get open process)]
                    (loop [mops value, own {}, state (update state :open dissoc process)]
                      (if-let [[f k v] (first mops)]
                        (if (= :append f)
                          (recur (rest mops)
                                 (update own k (fnil conj []) v)
                                 (update-in state [:known k] add [v]))
                          (let [bad (broken v (get before k #{}) (get sent k #{}) (get own k []))]
                            (recur (rest mops)
                                   own
                                   (cond-> (-> state
                                               (update :reads inc)
                                               (update-in [:known k] add v))
                                     (seq bad) (update :found conj (assoc bad :index index :key k :read v))))))
                        state)))

                  (update state :open dissoc process)))
              {:known {} :sent {} :open {} :reads 0 :found []}
              (h/client-ops history))]
        {:valid?     (empty? found)
         :read-count reads
         :broken     (frequencies (mapcat #(filter #{:stale :invented :repeated :own-append-lost} (keys %)) found))
         :found      (vec (take 8 found))}))))

(defn elle
  "Elle's checker without its plots, which need Graphviz. By itself it looks at transactions that depend on each other for
  a second, and then calls the run unknown. That isn't enough for some hundred of them. After more than a minute it can
  run out of 8 GB of memory."
  [model]
  (reify checker/Checker
    (check [_ _ history _]
      (la/check {:consistency-models [model], :cycle-search-timeout 20000} history))))

(defn enough
  "A run in which nothing was committed shows nothing."
  []
  (reify checker/Checker
    (check [_ _ history _]
      (let [counts (->> (h/client-ops history) (remove h/invoke?) (map :type) frequencies)]
        {:valid? (if (pos? (:ok counts 0)) true :unknown)
         :counts counts}))))

(defn last-reads
  "Whether some client read every list after the last append of all. Without that, nobody notices an append that got
  lost near the end."
  []
  (reify checker/Checker
    (check [_ _ history _]
      (let [ops         (h/client-ops history)
            lists       (fn [f op] (keep (fn [[g k]] (when (= f g) k)) (:value op)))
            appended    (into #{} (comp (filter h/ok?) (mapcat #(lists :append %))) ops)
            last-append (transduce (comp (filter #(seq (lists :append %))) (map :index)) max -1 ops)
            read        (into #{} (comp (filter h/ok?) (filter #(< last-append (:index %))) (mapcat #(lists :r %))) ops)
            unread      (sort (remove read appended))]
        {:valid?       (if (seq unread) :unknown true)
         :unread-count (count unread)
         :unread       (vec (take 20 unread))}))))

(defn refusals
  "The errors that clients got, which may only have the SQLSTATEs in `allowed`. An error without one comes from the
  workload, which gave up before COMMIT."
  [allowed]
  (reify checker/Checker
    (check [_ _ history _]
      (let [counts (->> (h/client-ops history)
                        (keep :error)
                        (map (fn [e] (if (map? e)
                                       [(:sqlstate e) (first (str/split-lines (str (or (:msg e) (:type e)))))]
                                       [nil (pr-str e)])))
                        frequencies
                        (sort-by val >)
                        (mapv (fn [[[state text] n]] [n state text])))
            other  (filterv (fn [[_ state _]] (not (contains? allowed state))) counts)]
        {:valid?     (empty? other)
         :unexpected (vec (take 20 other))
         :all        counts}))))

(defn summary
  "Another checker, and a file with what matters of its results"
  [checker file]
  (reify checker/Checker
    (check [_ test history opts]
      (let [{:keys [valid? elle rules enough last-reads refusals] :as results} (checker/check checker test history opts)
            plain #(if (keyword? %) (name %) %)]
        (when file
          (.writeValue (ObjectMapper.) (io/file file)
                       (walk/postwalk plain
                         {:valid     valid?
                          :model     (:expected-consistency-model test)
                          :elle      (:valid? elle)
                          :anomalies (vec (:anomaly-types elle))
                          :rules     (:valid? rules)
                          :reads     (:read-count rules)
                          :broken    (:broken rules)
                          :unread    (:unread-count last-reads)
                          :answers   (:counts enough)
                          :errors    (reduce (fn [sum [n state _]] (update sum (or state "none") (fnil + 0) n))
                                             {} (:all refusals))})))
        results))))

(defn append-test
  "The test, from the options of the command line."
  [{:keys [isolation expect rate time-limit label upsert-types summary-file] :as opts}]
  (let [model    (or expect (promises isolation))
        ; A plain INSERT may be refused with 23505. An upsert may not.
        allowed  (cond-> #{nil "40001" "40P01"} (not= [:on-conflict] (vec upsert-types)) (conj "23505"))
        opts     (assoc opts :nodes ["server"] :expected-consistency-model model)
        workload (((sql/workloads {:open open :error-fn error-fn}) :append) opts)]
    (merge tests/noop-test
           opts
           {:name      (str label " " (name isolation))
            :ssh       {:dummy? true}
            :client    (:client workload)
            ; The wrapper has to be around both parts, because it tells the second one which lists there are.
            :generator ((:wrap-generator workload)
                         (gen/clients
                           (gen/phases
                             (->> (:generator workload)
                                  (gen/stagger (/ rate))
                                  (gen/time-limit time-limit))
                             ; At the end one client reads every list, so a lost append shows up as a stale read.
                             (gen/on-threads #{0} (gen/each-thread (:final-generator workload))))))
            :checker   (summary (checker/compose {:elle       (elle model)
                                                  :rules      (list-rules)
                                                  :enough     (enough)
                                                  :last-reads (last-reads)
                                                  :refusals   (refusals allowed)})
                                summary-file)})))

(def cli-opts
  (cli/merge-opt-specs
    sql/cli-opts
    [[nil "--port PORT" "The port of the server on this machine."
      :missing "--port is required"
      :parse-fn parse-long]
     [nil "--label NAME" "What to call the server in the results."
      :default "lemmadb"]
     [nil "--expect MODEL" "Another consistency model for Elle, to see that the checker can fail."
      :parse-fn keyword]
     [nil "--summary-file FILE" "Where to write what matters of the results, as JSON"]
     ["-r" "--rate HZ" "Transactions per second over all clients."
      :default 100
      :parse-fn parse-long
      :validate [pos? "Must be positive."]]]))

(defn -main [& args]
  (cli/run! (cli/single-test-cmd {:test-fn append-test :opt-spec cli-opts}) args))
