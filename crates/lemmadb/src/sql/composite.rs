//! Standalone composite types share the namespace of domains, enums and relation row types.
//! Their catalog relation describes the fields. It has no storage or table permissions.

use super::ast::{Attribute, ColumnDef, Name, Statement};
use super::catalog::{SCHEMA, Table, entry, misfit, statement, text_at};
use super::enums::key;
use super::run::{Row, Work, failure, size_in_log};
use super::schema::physical;
use super::types::Type;
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::{Db, Outcome};

pub(super) struct Shape {
    pub name: Name,
    pub fields: Vec<(Name, Type)>,
}

impl super::Connection {
    fn parameter_shape(&self, id: u32) -> Result<Option<Shape>, Error> {
        let turn = self.store.look()?;
        let xid = self.transaction.as_ref().map_or(turn.reader(), |transaction| transaction.xid);
        let row = turn.view().get(xid, SCHEMA, id.into());
        row.filter(|row| text_at(row, 0) == "composite").map(|row| definition(&row)).transpose()
    }

    /// A driver can supply the named type's OID at Parse instead of asking the statement to infer it.
    pub(crate) fn composite_parameter(&self, oid: u32) -> Result<Option<Type>, Error> {
        let Some(id @ 1..=1_000_000_000) = oid.checked_sub(16384).map(|offset| offset / 2) else {
            return Ok(None);
        };
        let kind = Type::Composite(id);
        Ok((kind.oid() == oid && self.parameter_shape(id)?.is_some()).then_some(kind))
    }

    pub(crate) fn receive_composite(&self, id: u32, bytes: &[u8]) -> Result<Value, Error> {
        self.parameter_shape(id)?.ok_or_else(|| Error::new("42704", "composite type no longer exists"))?.receive(bytes)
    }
}

impl Shape {
    pub fn table(&self) -> Table {
        Table {
            standalone: true,
            name: physical(&self.name),
            columns: self.fields.iter().map(|(name, kind)| ColumnDef::new(name.clone(), *kind)).collect(),
            ..Table::default()
        }
    }

    fn validate(&self) -> Result<(), Error> {
        super::define::check_columns(&self.table())?;
        for (name, kind) in &self.fields {
            if kind.is_vector() || kind.each().is_reg() {
                return Err(Error::unsupported("catalog references in a composite type").at(name.at));
            }
        }
        Ok(())
    }

    pub fn oids(&self) -> Value {
        Value::Text(self.fields.iter().flat_map(|(_, field)| field.oid().to_be_bytes()).collect())
    }

    pub fn parse(&self, text: &str, style: super::types::Style) -> Result<Value, Error> {
        let fields = literal(text, self.fields.len())?;
        let mut args = vec![self.oids()];
        for (value, (_, field)) in fields.into_iter().zip(&self.fields) {
            args.push(match value {
                Some(text) => {
                    let value = field.parse_in(&text, style)?;
                    Value::Text(field.send(&value).ok_or_else(|| misfit("invalid record field"))?)
                }
                None => Value::Null,
            });
        }
        pack(&args)
    }

    /// Check the envelope before reading any field payload. Re-encode the decoded
    /// members so column lengths, precision and the native binary representation apply.
    pub fn receive(&self, mut bytes: &[u8]) -> Result<Value, Error> {
        let number = |rest: &mut &[u8]| {
            let (word, tail) =
                rest.split_first_chunk().ok_or_else(|| Error::new("08P01", "insufficient data left in message"))?;
            *rest = tail;
            Ok::<_, Error>(i32::from_be_bytes(*word))
        };
        super::eval::check_size(bytes.len())?;
        let width = number(&mut bytes)?;
        let expected = self.fields.len();
        if width != expected as i32 {
            return Err(Error::new("42804", format!("wrong number of columns: {width}, expected {expected}")));
        }
        let mut args = vec![self.oids()];
        let mut size = 4 + 8 * expected;
        for (at, (_, field)) in self.fields.iter().enumerate() {
            let index = at + 1;
            let oid = number(&mut bytes)? as u32;
            if oid != field.oid() {
                let name = Type::from_oid(oid).map_or("-", Type::name);
                let types = format!("{oid} ({name}) instead of expected {} ({})", field.oid(), field.name());
                return Err(Error::new("42804", format!("binary data has type {types} in record column {index}")));
            }
            let len = number(&mut bytes)?;
            if len == -1 {
                args.push(Value::Null);
                continue;
            }
            let Some((data, tail)) = usize::try_from(len).ok().and_then(|size| bytes.split_at_checked(size)) else {
                return Err(Error::new("22P03", "insufficient data left in message"));
            };
            bytes = tail;
            let value = field.receive(data).map_err(|error| match error.message.as_str() {
                "incorrect binary data format" => {
                    Error::new("22P03", format!("improper binary format in record column {index}"))
                }
                _ => error,
            })?;
            let encoded = field.send(&value).ok_or_else(|| misfit("invalid record field"))?;
            size += encoded.len();
            super::eval::check_size(size)?;
            args.push(Value::Text(encoded));
        }
        if !bytes.is_empty() {
            return Err(Error::new("22P03", "incorrect binary data format"));
        }
        pack(&args)
    }

    pub fn row(&self) -> Row {
        let key = key(&physical(&self.name));
        let sql = Statement::Composite(self.name.clone(), self.fields.clone()).to_string();
        entry("composite", &key, &key, 0, Some(sql))
    }
}

pub(super) fn definition(row: &[Value]) -> Result<Shape, Error> {
    if text_at(row, 0) == "composite"
        && let Some(Statement::Composite(name, fields)) = statement(row)?
        && matches!(row[3], Value::Int(0))
    {
        let shape = Shape { name, fields };
        let expected = shape.row();
        if [1, 2, 4].iter().all(|&i| text_at(row, i) == text_at(&expected, i)) && shape.validate().is_ok() {
            return Ok(shape);
        }
    }
    Err(misfit("invalid composite type definition"))
}

/// Check both the catalog binding and every field before admitting a stored record.
pub(super) fn check_columns(db: &Db, xid: u64, table: &Table) -> Result<(), Error> {
    let mut columns = Vec::new();
    for (at, column) in table.columns.iter().enumerate() {
        let Type::Composite(id) = column.kind else { continue };
        let row = db.get(xid, SCHEMA, id.into()).ok_or_else(|| misfit("missing composite type"))?;
        let shape = definition(&row)?;
        if column.domain.as_ref().map(physical) != Some(physical(&shape.name)) {
            return Err(misfit("composite column refers to another type"));
        }
        columns.push((at, shape));
    }
    let bad = || misfit("invalid stored composite value");
    for (_, row) in db.scan(xid, table.number).ok_or_else(|| misfit("missing composite table"))? {
        for (at, shape) in &columns {
            let bytes = match row.get(*at) {
                Some(Value::Null) => continue,
                Some(Value::Text(bytes)) => bytes,
                _ => return Err(bad()),
            };
            let mut fields = Fields::read(bytes).ok_or_else(bad)?;
            for (_, kind) in &shape.fields {
                let (stored, data) = fields.next().ok_or_else(bad)?;
                if stored != kind.plain() {
                    return Err(bad());
                }
                if let Some(data) = data {
                    kind.receive(data).map_err(|_| bad())?;
                }
            }
            if fields.left != 0 || !fields.bytes.is_empty() {
                return Err(bad());
            }
        }
    }
    Ok(())
}

impl Work<'_> {
    pub fn create_composite(&mut self, name: &Name, fields: &[(Name, Type)]) -> Result<Answer, Error> {
        self.settle(false)?;
        self.guard_objects()?;
        self.turn.rest_on_all();
        let shape = Shape { name: self.new_type_name(name)?, fields: fields.to_vec() };
        shape.validate()?;
        let row = shape.row();
        definition(&row)?;
        self.add_entry(row)?;
        self.tagged("CREATE TYPE")
    }

    pub(super) fn is_composite(&self, full: &str) -> bool {
        super::catalog::row_named(self.turn.view(), self.transaction.xid, &key(full))
            .is_some_and(|(_, row)| text_at(&row, 0) == "composite")
    }

    pub fn alter_composite(&mut self, name: &Name, action: &Attribute) -> Result<Answer, Error> {
        self.settle(false)?;
        self.guard_objects()?;
        self.turn.rest_on_all();
        let Some((id, row)) = self.type_entry(name)? else {
            return Err(Error::new("42704", format!("type \"{}\" does not exist", name.shown())));
        };
        if text_at(&row, 0) != "composite" {
            return Err(Error::new("42809", format!("\"{}\" is not a composite type", name.text)));
        }
        let mut shape = definition(&row)?;
        if !self.type_columns(&shape.name)?.is_empty() {
            return Err(Error::unsupported("altering attributes of a composite type used by a column"));
        }
        let position = |name: &Name| shape.fields.iter().position(|(field, _)| field.text == name.text);
        let find = |name: &Name| {
            position(name).ok_or_else(|| Error::new("42703", format!("column \"{}\" does not exist", name.text)))
        };
        let free = |name: &Name| {
            if position(name).is_some() {
                Err(Error::new(
                    "42701",
                    format!("column \"{}\" of relation \"{}\" already exists", name.text, shape.name.text),
                ))
            } else {
                Ok(())
            }
        };
        match action {
            Attribute::Add(field, kind) => {
                free(field)?;
                shape.fields.push((field.clone(), *kind));
            }
            Attribute::Rename(field, new) => {
                let at = find(field)?;
                free(new)?;
                shape.fields[at].0 = new.clone();
            }
            Attribute::Change(field, kind) => {
                let at = find(field)?;
                shape.fields[at].1 = *kind;
            }
        }
        shape.validate()?;
        let row = shape.row();
        definition(&row)?;
        let size = size_in_log(&row);
        match self.turn.update(self.transaction.xid, SCHEMA, id, row) {
            Outcome::Done => self.wrote_definition(size)?,
            Outcome::Blocked(_) | Outcome::Missing => return Err(failure(Outcome::Conflict)),
            other => return Err(failure(other)),
        }
        self.tagged("ALTER TYPE")
    }

    pub(super) fn shape(&self, id: u32) -> Result<Shape, Error> {
        let row = self
            .turn
            .view()
            .get(self.transaction.xid, SCHEMA, id.into())
            .ok_or_else(|| Error::new("42704", "composite type no longer exists"))?;
        definition(&row)
    }
}

/// The input syntax of a record. An unquoted empty field is NULL. Quotes
/// distinguish the empty string from NULL and protect commas and parentheses.
pub fn literal(input: &str, width: usize) -> Result<Vec<Option<String>>, Error> {
    let bad = |why| Error::new("22P02", format!("malformed record literal: \"{input}\"")).detail(why);
    let mut chars = input.trim_matches(|c: char| c.is_ascii_whitespace()).chars().peekable();
    if chars.next() != Some('(') {
        return Err(bad("Missing left parenthesis."));
    }
    let mut values = Vec::new();
    for i in 0..width {
        if i != 0 && chars.next() != Some(',') {
            return Err(bad("Too few columns."));
        }
        if matches!(chars.peek(), Some(',' | ')')) {
            values.push(None);
            continue;
        }
        let mut value = String::new();
        let mut quoted = false;
        while let Some(&c) = chars.peek() {
            if !quoted && matches!(c, ',' | ')') {
                break;
            }
            chars.next();
            match c {
                '\\' => value.push(chars.next().ok_or_else(|| bad("Unexpected end of input."))?),
                '"' if quoted && chars.peek() == Some(&'"') => {
                    chars.next();
                    value.push('"');
                }
                '"' => quoted = !quoted,
                _ => value.push(c),
            }
        }
        if chars.peek().is_none() {
            return Err(bad("Unexpected end of input."));
        }
        values.push(Some(value));
    }
    if chars.next() != Some(')') {
        return Err(bad("Too many columns."));
    }
    if chars.next().is_some() {
        return Err(bad("Junk after right parenthesis."));
    }
    Ok(values)
}

/// Keep each result in PostgreSQL's binary record format. Its field types and
/// lengths let a field selection read one value without parsing its printed text.
pub fn pack(args: &[Value]) -> Result<Value, Error> {
    let [Value::Text(types), values @ ..] = args else { return Err(misfit("missing record fields")) };
    let mut bytes = (values.len() as u32).to_be_bytes().to_vec();
    let (oids, rest) = types.as_chunks::<4>();
    if !rest.is_empty() || oids.len() != values.len() {
        return Err(misfit("incorrect record width"));
    }
    for (oid, value) in oids.iter().zip(values) {
        bytes.extend(oid);
        match value {
            Value::Null => bytes.extend((-1i32).to_be_bytes()),
            Value::Text(data) => {
                super::eval::check_size(bytes.len() + 4 + data.len())?;
                bytes.extend((data.len() as i32).to_be_bytes());
                bytes.extend(data);
            }
            _ => return Err(misfit("invalid record field")),
        }
    }
    Ok(Value::Text(bytes))
}

struct Fields<'a> {
    bytes: &'a [u8],
    left: usize,
}

impl<'a> Fields<'a> {
    fn read(bytes: &'a [u8]) -> Option<Self> {
        let (count, bytes) = bytes.split_first_chunk()?;
        Some(Self { bytes, left: u32::from_be_bytes(*count) as usize })
    }
    fn next(&mut self) -> Option<(Type, Option<&'a [u8]>)> {
        self.left = self.left.checked_sub(1)?;
        let (oid, rest) = self.bytes.split_first_chunk()?;
        let kind = Type::from_oid(u32::from_be_bytes(*oid))?;
        let (len, rest) = rest.split_first_chunk()?;
        let (value, rest) = match i32::from_be_bytes(*len) {
            -1 => (None, rest),
            n => {
                let (bytes, rest) = rest.split_at_checked(n as usize)?;
                (Some(bytes), rest)
            }
        };
        self.bytes = rest;
        Some((kind, value))
    }
}

/// Wire records put lengths before field contents. Decode each field to compare its value,
/// then encode the fields in order with NULL after every present value.
pub(super) fn key_of(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut fields = Fields::read(bytes)?;
    let mut values = Vec::new();
    while fields.left != 0 {
        let (kind, data) = fields.next()?;
        values.push(match data {
            None => Value::Null,
            Some(data) => kind.bare(&kind.receive(data).ok()?),
        });
    }
    lemmadb_core::lemma_key::encode_key(&values, &vec![false; values.len()])
}

pub fn field(bytes: &[u8], index: usize, kind: Type) -> Result<Value, Error> {
    let bad = || misfit("invalid record field");
    let mut fields = Fields::read(bytes).ok_or_else(bad)?;
    for _ in 0..index {
        fields.next().ok_or_else(bad)?;
    }
    let (stored, data) = fields.next().ok_or_else(bad)?;
    if stored != kind.plain() {
        return Err(bad());
    }
    data.map_or(Ok(Value::Null), |bytes| kind.receive(bytes))
}

/// An assignment to one field of a NULL record starts with every other field NULL.
pub fn replace(types: &[u8], current: &Value, index: usize, new: &Value) -> Result<Value, Error> {
    let bad = || misfit("invalid record for field assignment");
    let mut old = match current {
        Value::Null => None,
        Value::Text(bytes) => Some(Fields::read(bytes).ok_or_else(bad)?),
        _ => return Err(bad()),
    };
    let mut args = vec![Value::Text(types.to_vec())];
    for at in 0..types.len() / 4 {
        let previous = match &mut old {
            Some(fields) => fields.next().ok_or_else(bad)?.1,
            None => None,
        };
        args.push(if at == index {
            lemmadb_core::lemma_row::copy_value(new)
        } else {
            previous.map_or(Value::Null, |data| Value::Text(data.to_vec()))
        });
    }
    pack(&args)
}

pub fn test(value: &Value, not: bool) -> Result<Value, Error> {
    let Value::Text(bytes) = value else { return Ok(Value::Flag(!not)) };
    let bad = || misfit("invalid record");
    let mut fields = Fields::read(bytes).ok_or_else(bad)?;
    while fields.left != 0 {
        let (_, data) = fields.next().ok_or_else(bad)?;
        if data.is_some() != not {
            return Ok(Value::Flag(false));
        }
    }
    Ok(Value::Flag(true))
}

pub fn print(bytes: &[u8], style: super::types::Style) -> Option<String> {
    let mut fields = Fields::read(bytes)?;
    let mut out = String::from("(");
    for index in 0..fields.left {
        if index != 0 {
            out.push(',');
        }
        let (kind, data) = fields.next()?;
        let Some(data) = data else { continue };
        let text = kind.print_in(&kind.receive(data).ok()?, style)?;
        let quote = text.is_empty()
            || text.contains(['(', ')', ',', '"', '\\'])
            || text.bytes().any(|b| b.is_ascii_whitespace());
        if quote {
            out.push('"');
        }
        for c in text.chars() {
            if matches!(c, '"' | '\\') {
                out.push(c);
            }
            out.push(c);
        }
        if quote {
            out.push('"');
        }
    }
    out.push(')');
    Some(out)
}
