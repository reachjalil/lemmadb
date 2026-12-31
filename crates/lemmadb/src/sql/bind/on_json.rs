//! Functions that make JSON out of any values, and out of whole rows.

use super::rows::{EXPAND, FIELDS};
use super::{Binder, Op, Total, Typed, Way, check_row, no_function};
use crate::sql::ast::{Call, Name, Node};
use crate::sql::eval::Exp;
use crate::sql::json::{Act, Shape};
use crate::sql::types::Type;
use crate::sql::types::Type::{Bool, Int4, Json, Jsonb, Text, Unknown};
use crate::sql::types::json::quote;
use crate::sql::types::jsonpath::KindOfPath;
use crate::{Error, Value};

/// Those that make one value of their arguments. Each of them takes any type.
const MAKERS: [&str; 8] = [
    "array_to_json",
    "json_build_array",
    "json_build_object",
    "jsonb_build_array",
    "jsonb_build_object",
    "row_to_json",
    "to_json",
    "to_jsonb",
];

/// Those that make one value of many rows
pub const TOTALS: [&str; 4] = ["json_agg", "json_object_agg", "jsonb_agg", "jsonb_object_agg"];

pub fn is_maker(name: &str) -> bool {
    MAKERS.contains(&name)
}

/// The functions that take one apart. Each is there for both types, with `json_` or `jsonb_` in front of this name. Then
/// come the types of its other arguments, and what it gives if that isn't the type itself.
const PARTS: &[(&str, &[Type], Option<Type>, Act)] = &[
    ("array_elements", &[], None, Act::Elements(false)),
    ("array_elements_text", &[], Some(Text), Act::Elements(true)),
    ("array_length", &[], Some(Int4), Act::Length),
    ("each", &[], None, Act::Each(false, false)),
    ("each_text", &[], Some(Text), Act::Each(false, true)),
    // These two take any number of texts.
    ("extract_path", &[], None, Act::Subscript(false)),
    ("extract_path_text", &[], Some(Text), Act::Subscript(true)),
    ("object_keys", &[], Some(Text), Act::Keys),
    ("strip_nulls", &[], None, Act::Strip),
    ("strip_nulls", &[Bool], None, Act::Strip),
    ("typeof", &[], Some(Text), Act::Sort),
];

/// The functions with this name that take one apart or change it, for so many arguments
pub fn ways(name: &str, count: usize) -> Vec<Way> {
    if let Some(what) = match name {
        "jsonb_path_exists" => Some(KindOfPath::Exists),
        "jsonb_path_query" => Some(KindOfPath::Rows),
        "jsonb_path_query_first" => Some(KindOfPath::First),
        "jsonb_path_query_array" => Some(KindOfPath::Array),
        _ => None,
    } {
        let mut wanted = vec![Jsonb, Type::Jsonpath, Jsonb, Bool];
        wanted.truncate(count.max(2));
        let result = if what == KindOfPath::Exists { Bool } else { Jsonb };
        return vec![(wanted, result, Op::Json(Act::Path(what), Jsonb))];
    }
    if let "jsonb_insert" | "jsonb_set" = name {
        let act = if name == "jsonb_set" { Act::Set } else { Act::Insert };
        let mut wanted = vec![Jsonb, Text.array(), Jsonb, Bool];
        // The last one has a default.
        wanted.truncate(count.max(3));
        return vec![(wanted, Jsonb, Op::Json(act, Jsonb))];
    }
    let (kind, own) = match name.split_once('_') {
        Some(("json", own)) => (Json, own),
        Some(("jsonb", own)) => (Jsonb, own),
        _ => return Vec::new(),
    };
    let way = |(_, more, result, act): &(_, &[Type], Option<Type>, Act)| {
        let mut wanted = [&[kind], *more].concat();
        if let Act::Subscript(_) = act {
            wanted.resize(count.max(2), Text);
        }
        (wanted, result.unwrap_or(kind), Op::Json(*act, kind))
    };
    PARTS.iter().filter(|(name, ..)| *name == own).map(way).collect()
}

/// The type that a function takes which needs a list of columns, and what it does
pub fn record(name: &Name) -> Option<(Type, Act)> {
    Some(match &name.text[..] {
        "json_to_record" => (Json, Act::Record),
        "json_to_recordset" => (Json, Act::Records),
        "jsonb_to_record" => (Jsonb, Act::Record),
        "jsonb_to_recordset" => (Jsonb, Act::Records),
        _ => return None,
    })
}

/// The names of the columns that a function in FROM gives, if they aren't the function's own name
pub fn columns(name: &str) -> &'static [&'static str] {
    match ways(name, 1).first() {
        Some((.., Op::Json(Act::Elements(_), _))) => &["value"],
        Some((.., Op::Json(Act::Each(..), _))) => &["key", "value"],
        _ if name == EXPAND => &FIELDS,
        _ if name == "pg_partition_ancestors" => &["relid"],
        _ => &[],
    }
}

/// The type that one of these gives
fn kind_of(name: &str) -> Type {
    if name.contains("jsonb") { Jsonb } else { Json }
}

fn text(words: &str) -> Exp {
    Exp::value(Value::Text(words.into()))
}

fn no_type() -> Error {
    Error::new("42804", "could not determine polymorphic type because input has type unknown")
}

/// Whether this is what `whole` makes of the name of a table
fn is_row(it: &Typed) -> bool {
    matches!(it.exp, Exp::Call(Op::Made(Shape::Row(_), _), _))
}

/// What an aggregate has put between its commas, as one value
pub fn enclosed(name: &str, it: Typed) -> Typed {
    let [open, close] = if name.ends_with("object_agg") { ["{ ", " }"] } else { ["[", "]"] };
    let all = Exp::Call(Op::Join, vec![text(open), it.exp, text(close)]);
    Typed::new(all, Json, it.at).cast(kind_of(name), false)
}

impl Binder<'_, '_> {
    /// The arguments of a call. For a function that makes JSON, the name of a table or a subquery is its whole row,
    /// but not yet where rows have to be compared.
    pub fn arguments(&mut self, call: &Call) -> Result<Vec<Typed>, Error> {
        let takes_rows = !call.distinct && (is_maker(&call.name.text) || TOTALS.contains(&&call.name.text[..]));
        let mut args = Vec::new();
        for arg in &call.args {
            args.push(match &arg.node {
                Node::Column(None, name) if takes_rows && self.is_row(name) => self.whole(name)?,
                _ => self.expr(arg)?,
            });
        }
        Ok(args)
    }

    /// Whether a name without a table means a table. A column comes first, also one of a query around it.
    fn is_row(&self, name: &Name) -> bool {
        let around = self.work.context.around.iter().flat_map(|scope| &scope.sources);
        let mut all = self.sources[self.hidden..].iter().chain(around);
        all.clone().find(|source| source.is(name)).is_some_and(|source| !source.is_value)
            && !all.any(|source| source.seen().any(|column| column.name == name.text))
    }

    /// `json_to_record(j) AS t (a int)` in FROM: what gives its objects, and what each column is of one
    pub fn records(&mut self, call: &Call, columns: &[(Name, Type)]) -> Result<(Exp, Vec<Exp>), Error> {
        let (name, at) = (&call.name, call.name.at);
        let Some((kind, act)) = record(name) else {
            // What is wrong with the call itself comes first.
            self.calls(call)?;
            let only = "a column definition list is only allowed for functions returning \"record\"";
            return Err(Error::new("42601", only).at(columns[0].0.at));
        };
        let args = self.arguments(call)?;
        let way = (vec![kind], kind, Op::Json(act, kind));
        let (args, (.., op)) = self.choose(vec![way], &name.shown(), args, at)?;
        let mut fields = Vec::new();
        for (place, (name, to)) in columns.iter().enumerate() {
            if columns[..place].iter().any(|(other, _)| other.text == name.text) {
                return Err(Error::new("42701", format!("column name \"{}\" specified more than once", name.text)));
            }
            fields.push(Exp::Call(Op::OfJson(kind, *to), vec![Exp::Column(0), text(&name.text)]));
        }
        let value = Exp::Call(op, args);
        Ok((if act.has_rows() { Exp::Call(Op::Rows, vec![value]) } else { value }, fields))
    }

    /// The columns of a function in FROM
    pub fn json_columns(&self, it: Typed) -> Vec<Typed> {
        if let Exp::Call(Op::Rows, rows) = &it.exp
            && let [Exp::Call(Op::Json(Act::Each(_, is_text), kind), args)] = &rows[..]
        {
            let keys = Exp::Call(Op::Json(Act::Each(true, *is_text), *kind), args.clone());
            return vec![Typed::call(Op::Rows, vec![keys], Text, it.at), it];
        }
        vec![it]
    }

    /// The row of a table or a subquery as a JSON object, which has a value for each column. It is NULL if an outer
    /// join has found no row there, and the primary key tells that.
    fn whole(&mut self, name: &Name) -> Result<Typed, Error> {
        let around = self.work.context.around.iter().rev().flat_map(|scope| &scope.sources);
        let own = &self.sources[self.hidden..];
        let is_own = own.iter().any(|source| source.is(name));
        let Some(source) = own.iter().chain(around).find(|source| source.is(name)).cloned() else {
            return Err(self.no_column(None, name).at(name.at));
        };
        // The row of a table changes with that, and a view keeps the columns that it has read at first.
        if self.work.context.views.has_met(&name.text) {
            return Err(Error::unsupported("the whole row of a table in a view").at(name.at));
        }
        let mut columns = Vec::new();
        for column in &source.columns {
            columns.push(if is_own {
                self.places.extend(if let Exp::Column(place) = column.exp { Some((place, name.at)) } else { None });
                Typed::new(column.exp.clone(), column.kind, name.at)
            } else {
                self.column(Some(name), &Name::new(&column.name[..], name.at))?
            });
        }
        let mut args = vec![Exp::value(Value::Flag(true))];
        if source.is_filled {
            let Some(key) = source.key.first() else {
                let what = "the whole row of what has no primary key, on a side of an outer join that can lack one,";
                return Err(Error::unsupported(what).at(name.at));
            };
            let is_null = Exp::Call(Op::IsNull, vec![columns[*key].exp.clone()]);
            args[0] = Exp::Call(Op::Not, vec![is_null]);
        }
        for (column, value) in source.columns.iter().zip(columns) {
            let mut key = String::new();
            quote(&column.name, &mut key);
            args.extend([text(&key), self.json_of(value)?]);
        }
        Ok(Typed::call(Op::Made(Shape::Row(false), Json), args, Json, name.at))
    }

    /// The text of a value as JSON, or NULL
    fn json_of(&mut self, arg: Typed) -> Result<Exp, Error> {
        check_row(arg.kind).map_err(|error| error.at(arg.at))?;
        let arg = self.any(arg)?;
        Ok(if arg.kind == Json { arg.exp } else { Exp::Call(Op::ToJson(arg.kind), vec![arg.exp]) })
    }

    /// A key and a value in turns, both as texts
    fn pairs(&mut self, args: Vec<Typed>) -> Result<Vec<Exp>, Error> {
        let mut pairs = Vec::new();
        for arg in args {
            let is_scalar = !matches!(arg.kind, Json | Jsonb | Type::Array(_));
            pairs.push(if is_scalar || pairs.len() % 2 == 1 {
                self.json_of(arg)?
            } else {
                let message = "key value must be scalar, not array, composite, or json";
                Exp::Failed(Box::new(Error::new("22023", message)))
            });
        }
        Ok(pairs)
    }

    /// A function that makes one value
    pub fn json_maker(&mut self, call: &Call, at: usize) -> Result<Typed, Error> {
        let (name, mut args) = (&call.name.text[..], self.arguments(call)?);
        let kind = kind_of(name);
        let exp = match (name, args.len()) {
            ("to_json" | "to_jsonb" | "array_to_json", 1) if args[0].kind == Unknown => return Err(no_type()),
            ("to_jsonb", 1) if args[0].kind == Jsonb => return Ok(Typed { at, ..args.remove(0) }),
            ("to_json" | "to_jsonb", 1) => self.json_of(args.remove(0))?,
            ("array_to_json", 1) if args[0].kind.element().is_some() => self.json_of(args.remove(0))?,
            ("array_to_json", 2) if args[0].kind.element().is_some() && args[1].kind == Bool => {
                return Err(Error::unsupported("array_to_json with a second argument").at(at));
            }
            ("row_to_json", 1) if is_row(&args[0]) => args.remove(0).exp,
            ("row_to_json", 2) if is_row(&args[0]) && args[1].kind == Bool => self.in_lines(args, at)?,
            ("json_build_array" | "jsonb_build_array", _) => {
                let texts = args.into_iter().map(|arg| self.json_of(arg)).collect::<Result<_, _>>()?;
                Exp::Call(Op::Made(Shape::Array, kind), texts)
            }
            ("json_build_object" | "jsonb_build_object", count) if count % 2 == 1 => {
                let hint = format!("The arguments of {name}() must consist of alternating keys and values.");
                let error = Error::new("22023", "argument list must have even number of elements").hint(hint);
                Exp::Failed(Box::new(error))
            }
            ("json_build_object" | "jsonb_build_object", _) => {
                Exp::Call(Op::Made(Shape::Object, kind), self.pairs(args)?)
            }
            _ => return Err(no_function(&call.name.shown(), &args, at)),
        };
        // What comes out is a value like any other. Only the name of a table is a row.
        let exp = Exp::Call(Op::Cast(Json, Json, false), vec![exp]);
        Ok(Typed::new(exp, Json, at).cast(kind, false))
    }

    /// `row_to_json(t, true)`, which has a line for each column
    fn in_lines(&mut self, mut args: Vec<Typed>, at: usize) -> Result<Exp, Error> {
        let has_lines = match args.remove(1).exp {
            exp if exp == Exp::value(Value::Flag(true)) => true,
            exp if exp == Exp::value(Value::Flag(false)) => false,
            _ => return Err(Error::unsupported("row_to_json with other words than true and false").at(at)),
        };
        Ok(match args.remove(0).exp {
            Exp::Call(_, columns) => Exp::Call(Op::Made(Shape::Row(has_lines), Json), columns),
            other => other,
        })
    }

    /// What an aggregate works out: texts with something between them. A NULL is a text here, `null`, so that only what
    /// FILTER leaves out is NULL.
    pub fn json_total(
        &mut self,
        call: &Call,
        mut args: Vec<Typed>,
        at: usize,
    ) -> Result<(Total, Vec<Exp>, Type, Type), Error> {
        let name = &call.name.text[..];
        let is_object = name.ends_with("object_agg");
        if args.len() != if is_object { 2 } else { 1 } {
            return Err(no_function(&call.name.shown(), &args, at));
        }
        if is_object && call.distinct {
            return Err(Error::unsupported(format!("DISTINCT in {name}")).at(at));
        }
        if is_object {
            let pair = Exp::Call(Op::Made(Shape::Pair, kind_of(name)), self.pairs(args)?);
            return Ok((Total::Join, vec![pair, text(", ")], Text, Text));
        }
        let arg = args.remove(0);
        if arg.kind == Unknown {
            return Err(no_type());
        }
        let raw = if call.distinct { Some(self.same(&arg)?) } else { None };
        let between = self.separator(&arg)?;
        let texts = [Exp::Call(Op::Coalesce, vec![self.json_of(arg)?, text("null")]), between];
        Ok(match raw {
            Some(raw) => (Total::Json, [raw.exp].into_iter().chain(texts).collect(), raw.kind, Text),
            None => (Total::Join, texts.into(), Text, Text),
        })
    }

    /// What stands in front of an entry that isn't the first one. An array and a row get a line of their own.
    fn separator(&mut self, arg: &Typed) -> Result<Exp, Error> {
        let has_line = match &arg.exp {
            Exp::Call(Op::Made(Shape::Row(_), _), args) => args[0].clone(),
            _ if arg.kind.element().is_some() => {
                Exp::Call(Op::Not, vec![Exp::Call(Op::IsNull, vec![self.same(arg)?.exp])])
            }
            _ => return Ok(text(", ")),
        };
        Ok(Exp::Call(Op::Case, vec![has_line, text(", \n "), text(", ")]))
    }
}
