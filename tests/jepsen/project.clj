(defproject lemmadb-jepsen "0.1.0"
  :description "Jepsen's list-append test against one LemmaDB server"
  :license {:name "Apache-2.0"}
  :dependencies [[org.clojure/clojure "1.12.7"]
                 [jepsen "0.3.16"]
                 [io.jepsen/sql "0.1.1"]
                 [com.github.seancorfield/next.jdbc "1.3.1118"]
                 [org.postgresql/postgresql "42.7.13"]]
  :main lemmadb.jepsen
  :jvm-opts ["-Xmx8g" "-Djava.awt.headless=true"])
