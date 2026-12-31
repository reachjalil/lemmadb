//! What a statement says, before anyone looks up its names.
//!
//! The parser makes these and the rest of `sql` reads them. A statement prints as SQL again,
//! since the catalog keeps each table and index as the text that makes it.

use super::json;
use super::types::{Math, Type};
pub use lemmadb_core::lemma_core::rowlock::RowMode;
use std::iter;

/// Table lock numbers follow PostgreSQL and lemma_lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TableLock {
    AccessShare = 1,
    RowShare,
    RowExclusive,
    ShareUpdateExclusive,
    Share,
    ShareRowExclusive,
    Exclusive,
    AccessExclusive,
}

/// A name, folded to lower case unless it was quoted, and its byte offset in the text
#[derive(Clone, Debug)]
pub struct Name {
    pub text: String,
    pub at: usize,
    /// What stands in front of it, as `public` does in `public.t`. Then `at` is where that begins.
    pub schema: Option<String>,
}

impl Name {
    pub fn new(text: impl Into<String>, at: usize) -> Name {
        Name { text: text.into(), at, schema: None }
    }

    /// A function that is called with words of the grammar, as in `trim(BOTH FROM a)`. PostgreSQL's messages show its
    /// schema then.
    pub fn special(text: &str, at: usize) -> Name {
        Name::new(text, at).of(Name::new("pg_catalog", at))
    }

    /// One from the catalog, which finds its table whatever the search_path says
    pub fn known(text: &str) -> Name {
        Name { schema: Some("public".to_string()), ..Name::new(text, 0) }
    }

    /// The same with the name of its schema in front of it
    pub fn of(self, schema: Name) -> Name {
        Name { at: schema.at, schema: Some(schema.text), ..self }
    }

    pub fn is_in(&self, schema: &str) -> bool {
        self.schema.as_deref() == Some(schema)
    }

    /// As messages show it
    pub fn shown(&self) -> String {
        self.schema.as_ref().map_or(self.text.clone(), |schema| format!("{schema}.{}", self.text))
    }
}

/// Names and expressions are equal if they say the same, wherever they stand.
impl PartialEq for Name {
    fn eq(&self, other: &Name) -> bool {
        (&self.schema, &self.text) == (&other.schema, &other.text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OnCommit {
    Preserve,
    Delete,
    Drop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SchemaRights {
    Usage,
    Create,
    All,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Statement {
    /// With the words that it begins with, `BEGIN` or `START TRANSACTION`, which are its answer too. What it doesn't say
    /// about the transaction is as the session has it by default.
    Begin(&'static str, Vec<Mode>),
    /// `SET TRANSACTION`, or `SET SESSION CHARACTERISTICS AS TRANSACTION` if the flag is set
    SetModes(Vec<Mode>, bool),
    SetConstraints(Vec<Name>, bool),
    CreateRole(Name, bool, bool, Option<Password>),
    AlterRole(Name, Option<bool>, Option<bool>, Option<Password>),
    DropRoles(Vec<Name>, bool),
    SchemaGrant(Vec<Name>, Vec<Name>, SchemaRights, Grantor, GrantAction),
    TableGrant(Vec<Name>, Vec<Name>, Vec<Privilege>, bool, Grantor, GrantAction),
    Membership(Vec<Name>, Vec<Name>, MembershipOptions, Grantor, bool),
    PublicUsage,
    Commit,
    Rollback,
    Savepoint(Name),
    /// `ROLLBACK TO SAVEPOINT`
    RollbackTo(Name),
    Release(Name),
    CreateTable(CreateTable),
    CreatePartition(Name, bool, Bounds),
    AttachPartition(Name, Bounds),
    DetachPartition(Name, Name),
    CreateTemp(CreateTable, OnCommit),
    CreateTableAs(CreateTableAs),
    CreateIndex(CreateIndex),
    Reindex(Name),
    Function(Box<super::routines::Routine>, bool),
    DropFunction(Name, Vec<Type>),
    FunctionOwner(Name, Vec<Type>, Name),
    Notice(String),
    Trigger(Name, super::triggers::Trigger),
    ChangeTrigger(Name, Name, Option<bool>),
    Domain(Name, super::domains::Change),
    Enum(Name, EnumAction),
    Composite(Name, Vec<(Name, Type)>),
    AlterComposite(Name, Attribute),
    CreateSequence(CreateSequence),
    CreateView(CreateView),
    Refresh {
        name: Name,
        concurrently: bool,
        no_data: bool,
    },
    AlterTable(AlterTable),
    Drop(Drop),
    /// `CREATE SCHEMA public`, with IF NOT EXISTS if the flag is set
    CreateSchema(Name, bool, Option<Name>),
    AlterSchemaOwner(Name, Option<Name>),
    RenameSchema(Name, Name),
    /// `CREATE EXTENSION plpgsql`, with IF NOT EXISTS if the flag is set
    CreateExtension(bool),
    /// Whether to restart identity columns and cascade to referencing tables
    Truncate(Vec<Name>, bool, bool, Vec<usize>),
    /// Each table and whether ONLY was specified, the mode and NOWAIT.
    Lock(Vec<(Name, bool)>, TableLock, bool),
    Insert(Insert),
    Update(Update),
    Delete(Delete),
    Merge(Box<Merge>),
    Select(Box<Select>),
    Declare(Declaration),
    Fetch {
        name: Name,
        direction: Direction,
        moving: bool,
    },
    Close(Option<Name>),
    /// `WITH` before an INSERT, UPDATE or DELETE. A SELECT has its own.
    With(With, Box<Statement>),
    Returning(Name, Box<Statement>, Box<Select>),
    Explain(Box<Statement>),
    /// `PREPARE name (types) AS` a query or a change
    Prepare(Name, Vec<Option<Type>>, Box<Statement>),
    /// With the values for the parameters
    Execute(Name, Vec<Expr>),
    /// Frees dead rows and writes a shorter log. That is always done for all tables, and those that the text names
    /// only have to be there.
    Vacuum(Vec<Name>),
    /// `SET name = value`, with the value as text. Some settings take a list. `None` is `DEFAULT`, and the flag is
    /// `LOCAL`.
    Set(Name, Option<Vec<String>>, bool),
    /// `None` is `RESET ALL`.
    Reset(Option<Name>),
    /// `SHOW ALL` has the name `all`.
    Show(Name),
    /// Forgets the prepared statement with this name, or all of them.
    Deallocate(Option<Name>),
    Listen(Name),
    Unlisten(Option<Name>),
    Notify(Name, Option<String>),
    /// Makes the session as it was when the client connected.
    DiscardAll,
    /// CREATE DATABASE and its kin, with the name of the database
    Database(Name, DatabaseAction),
    /// What ends something that LemmaDB doesn't have: the text and its tag. Pools send these with each connection
    /// that comes back to them.
    Nothing(&'static str, &'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub name: Name,
    pub scroll: Option<bool>,
    pub hold: bool,
    pub select: Box<Select>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Direction {
    Forward(i32),
    Backward(i32),
    All { backward: bool },
    Absolute(i32),
    Relative(i32),
}

impl Statement {
    /// Whether it looks at tables as soon as it is prepared. The others have no parameters to settle, and after a SET,
    /// for example, the transaction can still change its isolation.
    pub fn is_query(&self) -> bool {
        use Statement::{CreateTableAs, Delete, Explain, Insert, Select, Update, With};
        matches!(
            self,
            Select(_)
                | Statement::Declare(_)
                | Insert(_)
                | Update(_)
                | Delete(_)
                | Statement::Merge(_)
                | With(..)
                | Statement::Returning(..)
                | Explain(_)
                | CreateTableAs(_)
        )
    }

    /// The table to which it writes rows
    pub fn target(&self) -> Option<&Name> {
        match self {
            Statement::Merge(merge) => Some(&merge.table),
            Statement::Returning(_, inner, _) => inner.target(),
            Statement::Insert(Insert { table, .. })
            | Statement::Update(Update { table, .. })
            | Statement::Delete(Delete { table, .. }) => Some(table),
            _ => None,
        }
    }

    /// The first words of a statement that changes a definition or a whole table
    pub fn definition(&self) -> Option<String> {
        let (verb, what) = match self {
            Statement::CreateTable(_) | Statement::CreatePartition(..) | Statement::CreateTemp(..) => {
                ("CREATE", "table")
            }
            Statement::AttachPartition(..) | Statement::DetachPartition(..) => ("ALTER", "table"),
            Statement::CreateRole(..) => ("CREATE", "role"),
            Statement::AlterRole(..) => ("ALTER", "role"),
            Statement::DropRoles(..) => ("DROP", "role"),
            Statement::TableGrant(.., GrantAction::Revoke { .. })
            | Statement::Membership(.., false)
            | Statement::SchemaGrant(.., GrantAction::Revoke { .. }) => {
                return Some("REVOKE".into());
            }
            Statement::TableGrant(..)
            | Statement::Membership(..)
            | Statement::PublicUsage
            | Statement::SchemaGrant(..) => {
                return Some("GRANT".into());
            }
            Statement::Reindex(_) => return Some("REINDEX".into()),
            Statement::CreateIndex(_) => ("CREATE", "index"),
            Statement::Trigger(..) => ("CREATE", "trigger"),
            Statement::ChangeTrigger(.., None) => ("DROP", "trigger"),
            Statement::ChangeTrigger(.., Some(_)) => ("ALTER", "table"),
            Statement::Function(..) => ("CREATE", "function"),
            Statement::FunctionOwner(..) => ("ALTER", "function"),
            Statement::DropFunction(..) => ("DROP", "function"),
            Statement::Domain(_, super::domains::Change::Create(_)) => ("CREATE", "domain"),
            Statement::Domain(_, super::domains::Change::Add(_) | super::domains::Change::Move(_)) => {
                ("ALTER", "domain")
            }
            Statement::Domain(_, super::domains::Change::Drop) => ("DROP", "domain"),
            Statement::Composite(..) | Statement::Enum(_, EnumAction::Create(_)) => ("CREATE", "type"),
            Statement::Enum(_, EnumAction::Drop(_)) => ("DROP", "type"),
            Statement::Enum(..) | Statement::AlterComposite(..) => ("ALTER", "type"),
            Statement::CreateSequence(_) => ("CREATE", "sequence"),
            Statement::CreateView(create) if create.materialized => ("CREATE", "materialized view"),
            Statement::Refresh { .. } => ("REFRESH", "materialized view"),
            Statement::CreateView(_) => ("CREATE", "view"),
            Statement::CreateSchema(..) => ("CREATE", "schema"),
            Statement::AlterSchemaOwner(..) | Statement::RenameSchema(..) => ("ALTER", "schema"),
            Statement::AlterTable(alter) => ("ALTER", alter.what),
            Statement::Drop(drop) => ("DROP", drop.what),
            Statement::Truncate(..) => ("TRUNCATE", "table"),
            Statement::Database(_, action) => return Some(action.tag().to_string()),
            _ => return None,
        };
        Some(format!("{verb} {}", what.to_uppercase()))
    }
}

/// A SQL password is input only. Never include it in a printed statement or diagnostics.
#[derive(Clone, PartialEq)]
pub struct Password(pub Option<String>);

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(REDACTED)")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Grantor {
    Implicit,
    Named(Name),
    CurrentUser,
    CurrentRole,
    SessionUser,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GrantAction {
    Grant { option: bool },
    Revoke { option_only: bool, cascade: bool },
}

/// Omitted options leave an existing grant unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MembershipOptions {
    pub admin: Option<bool>,
    pub cascade: bool,
    pub inherit: Option<bool>,
    pub set: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Privilege {
    pub right: &'static str,
    pub column: Option<Name>,
}

pub const SEQUENCE_RIGHTS: [&str; 3] = ["USAGE", "SELECT", "UPDATE"];
pub const COLUMN_RIGHTS: [&str; 4] = ["SELECT", "INSERT", "UPDATE", "REFERENCES"];
pub const TABLE_RIGHTS: [&str; 8] =
    ["SELECT", "INSERT", "UPDATE", "DELETE", "TRUNCATE", "REFERENCES", "TRIGGER", "MAINTAIN"];

/// What is done with a whole database
#[derive(Clone, Debug, PartialEq)]
pub enum DatabaseAction {
    /// With its options, each with a value or `None` for `DEFAULT`
    Create(Vec<(Name, Option<String>)>),
    /// `is_forced` ends the sessions that are in it.
    Drop {
        if_exists: bool,
        is_forced: bool,
    },
    RenameTo(Name),
    /// Sets the time zone UTC, which every session begins with anyway
    SetUtc,
}

impl DatabaseAction {
    /// Its first words, which are its answer too
    pub fn tag(&self) -> &'static str {
        match self {
            DatabaseAction::Create(_) => "CREATE DATABASE",
            DatabaseAction::Drop { .. } => "DROP DATABASE",
            DatabaseAction::RenameTo(_) | DatabaseAction::SetUtc => "ALTER DATABASE",
        }
    }
}

/// What a transaction can be
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Isolation(Isolation),
    ReadOnly(bool),
    /// Only a SERIALIZABLE transaction would do anything else.
    Deferrable(bool),
}

/// SERIALIZABLE validates a fixed snapshot again before committing writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Isolation {
    /// The same as the next one, as in PostgreSQL. Only SHOW makes a difference.
    ReadUncommitted,
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CreateTable {
    pub partition: Option<(PartitionBy, Name)>,
    pub name: Name,
    pub if_not_exists: bool,
    pub columns: Vec<ColumnDef>,
    /// PRIMARY KEY and UNIQUE, of columns and of the table
    pub keys: Vec<Key>,
    /// CHECK, of columns and of the table
    pub checks: Vec<Check>,
    pub foreign: Vec<ForeignKey>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PartitionBy {
    #[default]
    Range,
    List,
    Hash,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PartitionValues {
    Range(i64, i64),
    Hash { modulus: u32, remainder: u32 },
    List(Vec<Expr>),
    Default,
}

#[derive(Clone, Debug)]
pub struct Bounds {
    pub parent: Name,
    pub values: PartitionValues,
    pub at: usize,
    pub low_at: usize,
    pub high_at: usize,
}

impl PartialEq for Bounds {
    fn eq(&self, other: &Self) -> bool {
        self.parent == other.parent && self.values == other.values
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ForeignKey {
    pub name: Name,
    pub columns: Vec<Name>,
    pub parent: Name,
    /// Empty until the primary key is known.
    pub referenced: Vec<Name>,
    pub on_delete: ReferenceAction,
    pub delete_columns: Vec<Name>,
    pub on_update: ReferenceAction,
    /// None for NOT DEFERRABLE, otherwise whether checks start deferred.
    pub initially_deferred: Option<bool>,
    pub match_full: bool,
    pub not_valid: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReferenceAction {
    #[default]
    NoAction,
    Restrict,
    Cascade,
    SetNull,
    SetDefault,
}

impl ReferenceAction {
    pub fn code(self) -> &'static str {
        match self {
            Self::NoAction => "a",
            Self::Restrict => "r",
            Self::Cascade => "c",
            Self::SetNull => "n",
            Self::SetDefault => "d",
        }
    }
}

/// `CREATE TABLE name (columns) AS` a query
#[derive(Clone, Debug, PartialEq)]
pub struct CreateTableAs {
    pub name: Name,
    pub if_not_exists: bool,
    /// Other names for its first columns
    pub columns: Vec<Name>,
    pub select: Box<Select>,
    /// `WITH NO DATA`
    pub is_empty: bool,
}

/// Whether a view checks its own filter or those of its sources too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckOption {
    Local,
    Cascaded,
}

/// `CREATE VIEW name (columns) AS` a query
#[derive(Clone, Debug, PartialEq)]
pub struct CreateView {
    pub check: Option<CheckOption>,
    pub temporary: bool,
    pub materialized: bool,
    pub no_data: bool,
    pub name: Name,
    /// `OR REPLACE`
    pub replaces: bool,
    /// Other names for its first columns
    pub columns: Vec<Name>,
    pub select: Box<Select>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnDef {
    /// Calculated on each write after BEFORE triggers, then stored like any other column.
    pub generated: Option<Expr>,
    /// The declared name of a domain or an enum, resolved when the table is created.
    pub domain: Option<Name>,
    pub name: Name,
    pub kind: Type,
    /// NOT NULL, also as part of a primary key or an identity
    pub not_null: bool,
    pub default: Option<Expr>,
    pub identity: Option<Identity>,
    /// What stands in the parentheses of an identity. The catalog only has the name of the sequence there.
    pub options: Vec<Counting>,
    /// The name in front of NOT NULL. In the catalog it is the one of the sequence behind the column, if that has kept it
    /// from when the table or the column had another name. LemmaDB 0.2.0 reads such a text too, and doesn't mind the name.
    pub label: Option<Name>,
}

impl ColumnDef {
    pub fn new(name: Name, kind: Type) -> ColumnDef {
        ColumnDef {
            generated: None,
            name,
            kind,
            domain: None,
            not_null: false,
            default: None,
            identity: None,
            options: Vec::new(),
            label: None,
        }
    }

    /// Whether it is GENERATED .. AS IDENTITY
    pub fn is_identity(&self) -> bool {
        matches!(self.identity, Some(Identity::Always | Identity::ByDefault))
    }
}

/// What a column is that counts
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Identity {
    /// `serial` and its kind. For PostgreSQL such a column has a default.
    Serial,
    /// Only the database gives values.
    Always,
    ByDefault,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CreateSequence {
    pub name: Name,
    pub if_not_exists: bool,
    pub options: Vec<Counting>,
}

/// Something that a sequence is told
#[derive(Clone, Debug, PartialEq)]
pub enum Counting {
    /// `AS integer`, whose limits it has if nothing else is said
    As(Type),
    /// `INCREMENT BY`
    By(i64),
    /// `MINVALUE`, or `NO MINVALUE`
    Least(Option<i64>),
    /// `MAXVALUE`, or `NO MAXVALUE`
    Most(Option<i64>),
    /// `START WITH`
    Start(i64),
    /// `CYCLE`, or `NO CYCLE`
    Cycles(bool),
    /// How many numbers a session takes at once. Here it always takes one.
    Cache(i64),
    /// `RESTART WITH`, or without a number from where it started
    Restart(Option<i64>),
    /// `OWNED BY` a column, with which it is dropped, or `OWNED BY NONE`
    Owner(Option<(Name, Name)>),
    /// `SEQUENCE NAME`, which only an identity has
    Called(Name),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    /// Empty if the text has none. Its place is where the key begins.
    pub name: Name,
    pub columns: Vec<Name>,
    pub primary: bool,
    pub exclusion: bool,
    pub nulls_equal: bool,
    /// The one that USING INDEX makes a key of, and then no columns are named
    pub index: Option<Name>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    /// Empty if the text has none
    pub name: Name,
    pub expr: Expr,
    pub not_valid: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum IndexKey<C> {
    #[default]
    Direct,
    /// One expression per key position. A bare column has none and INCLUDE columns are left out.
    Expression(Vec<Option<IndexFunction>>, Vec<(C, IndexTest)>),
    Hash,
    /// A comparison between an integer column and a constant.
    Partial(C, Binary, i64),
    Filter(Vec<(C, IndexTest)>),
}

/// A built-in text function with its position for type errors.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexCall {
    pub(super) name: Name,
    pub(super) op: super::eval::Op,
    pub(super) result: Type,
}

#[derive(Clone, Debug, PartialEq)]
pub enum IndexFunction {
    /// Calls in evaluation order, starting with the one that reads the column.
    Text(Vec<IndexCall>),
    Remainder(std::num::NonZeroI32),
}

impl IndexFunction {
    pub fn name(&self) -> &str {
        match self {
            Self::Text(calls) => &calls.last().expect("a text index has a call").name.text,
            Self::Remainder(_) => "expr",
        }
    }
}

impl<C> IndexKey<C> {
    pub fn function(&self, position: usize) -> Option<&IndexFunction> {
        match self {
            Self::Expression(functions, _) => functions.get(position)?.as_ref(),
            _ => None,
        }
    }

    pub(super) fn tests(&self) -> &[(C, IndexTest)] {
        match self {
            Self::Expression(_, tests) | Self::Filter(tests) => tests,
            _ => &[],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum IndexTest {
    Integer(Binary, i64),
    Text(Binary, String),
    Null(bool),
    Flag(bool),
    Is(bool, bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct CreateIndex {
    pub key: IndexKey<Name>,
    pub include: Vec<Name>,
    pub descending: bool,
    /// `None` for `table_column_idx`, or the first free name after it
    pub name: Option<Name>,
    pub if_not_exists: bool,
    pub unique: bool,
    pub nulls_equal: bool,
    pub table: Name,
    pub columns: Vec<Name>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlterTable {
    /// `table`, `index`, `sequence` or `view`
    pub what: &'static str,
    pub if_exists: bool,
    pub name: Name,
    /// If one gives another name, it is the only one.
    pub actions: Vec<Action>,
}

/// What ALTER TABLE does. A flag behind a name is `IF EXISTS`, and one behind that is CASCADE.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// What CREATE TABLE has between two commas: a column with its keys and checks, or only one of those
    Add(CreateTable),
    DropColumn(Name, bool, bool),
    DropConstraint(Name, bool, bool),
    /// `None` is DROP DEFAULT.
    Default(Name, Option<Expr>),
    /// SET NOT NULL, or DROP NOT NULL if the flag isn't set
    NotNull(Name, bool),
    /// With the value behind USING
    Type(Name, Type, Option<Expr>),
    /// ADD GENERATED .. AS IDENTITY, with the options of its sequence
    Identify(Name, Identity, Vec<Counting>),
    DropIdentity(Name, bool),
    /// SET GENERATED, and what the sequence of an identity is told
    Tell(Name, Option<Identity>, Vec<Counting>),
    /// Another name for the table, the index or the sequence
    Rename(Name),
    /// ALTER SEQUENCE
    Count(Vec<Counting>),
    /// OWNER TO, with `None` for `CURRENT_USER` and the like
    Owner(Option<Name>),
    RenameColumn(Name, Name),
    RenameConstraint(Name, Name),
    AlterConstraint(Name, Option<bool>),
    ValidateConstraint(Name),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Drop {
    /// `table`, `index`, `sequence` or `view`
    pub what: &'static str,
    pub names: Vec<Name>,
    pub if_exists: bool,
    pub cascades: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Merge {
    pub table: Name,
    pub alias: Option<Name>,
    pub source: Source,
    pub on: Expr,
    pub branches: Vec<Branch>,
    pub returning: Vec<MergeItem>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Match {
    Both,
    SourceOnly,
    TargetOnly,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Branch {
    pub found: Match,
    pub condition: Option<Expr>,
    pub action: MergeAction,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MergeAction {
    Nothing,
    Update(Vec<Assign>),
    Delete,
    Insert(Box<Insert>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum MergeItem {
    Action(Option<Name>),
    Output(Item),
}

#[derive(Clone, Debug, PartialEq)]
pub struct InsertColumn {
    pub name: Name,
    pub path: Vec<Subscript>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Insert {
    pub table: Name,
    pub alias: Option<Name>,
    /// All of them if none is named
    pub columns: Vec<InsertColumn>,
    /// OVERRIDING SYSTEM VALUE, or USER VALUE if the flag isn't set
    pub overriding: Option<bool>,
    pub rows: Rows,
    pub conflict: Option<Conflict>,
    pub returning: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Rows {
    /// `None` is `DEFAULT`.
    Values(Vec<Vec<Option<Expr>>>),
    Select(Box<Select>),
    /// `DEFAULT VALUES`
    Defaults,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    pub predicate: Vec<(Name, IndexTest)>,
    pub constraint: Option<Name>,
    /// Any unique index if none is named, which only DO NOTHING may leave out
    pub columns: Vec<(Name, Option<IndexFunction>)>,
    /// `None` is DO NOTHING. In the expressions, `excluded` is the row that wasn't inserted.
    pub update: Option<(Vec<Assign>, Option<Expr>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Assign {
    pub column: Name,
    pub path: Vec<Subscript>,
    /// What stands behind a dot. No type has fields, but in `SET city.name = 'Rome'` it is easy to write one.
    pub field: Option<Name>,
    /// `None` is `DEFAULT`.
    pub value: Option<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub joined: Option<(Name, Option<Name>)>,
    pub table: Name,
    pub alias: Option<Name>,
    pub set: Vec<Assign>,
    pub filter: Option<Expr>,
    pub returning: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Delete {
    pub joined: Option<(Name, Option<Name>)>,
    pub table: Name,
    pub alias: Option<Name>,
    pub filter: Option<Expr>,
    pub returning: Vec<Item>,
}

/// `WITH`, which gives names to queries. There are none without one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct With {
    /// `RECURSIVE`, so that a query can use its own name
    pub is_recursive: bool,
    pub queries: Vec<Named>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub name: Name,
    /// Other names for its first columns
    pub columns: Vec<Name>,
    pub query: Box<Select>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Select {
    pub with: With,
    /// Without ON
    pub distinct: bool,
    /// What `DISTINCT ON` compares. It sorts the rows too, as far as ORDER BY doesn't say how.
    pub distinct_on: Vec<Order>,
    /// Can be empty, and then each row is
    pub items: Vec<Item>,
    /// Joined from left to right
    pub from: Vec<Join>,
    pub filter: Option<Expr>,
    pub group: Vec<Expr>,
    pub grouping: Option<Grouping>,
    pub having: Option<Expr>,
    pub windows: Vec<(Name, Window)>,
    pub order: Vec<Order>,
    pub limit: Option<Expr>,
    pub with_ties: bool,
    pub offset: Option<Expr>,
    pub locking: Option<Locking>,
    /// Whether a sequence counts for it, so that it can't only read. This is known of a whole statement.
    pub counts: bool,
    /// Whether it takes advisory locks or gives them back, which is known in the same way
    pub locks: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Grouping {
    Rollup,
    Cube,
    /// Each set names positions in the GROUP BY list. An empty set gives the grand total.
    Sets(Vec<Vec<usize>>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Locking {
    pub mode: RowMode,
    pub of: Option<Name>,
    pub wait: LockWait,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LockWait {
    Wait,
    NoWait,
    SkipLocked,
}

pub fn lock_clause(mode: RowMode) -> &'static str {
    match mode {
        RowMode::Update => "FOR UPDATE",
        RowMode::NoKeyUpdate => "FOR NO KEY UPDATE",
        RowMode::Share => "FOR SHARE",
        RowMode::KeyShare => "FOR KEY SHARE",
    }
}

impl Select {
    /// `SELECT *` around what is a query but no SELECT, for the ORDER BY and the limits behind that
    pub fn around(body: From, at: usize) -> Select {
        let items = vec![Item::All(Name::new("*", at))];
        Select { items, from: vec![Join::first(Source::of(body))], ..Select::default() }
    }

    /// What it only stands around, if it does
    pub fn body(&self) -> Option<&From> {
        match &self.from[..] {
            [Join { source: Source { from: body @ (From::Set(..) | From::Values(_)), .. }, .. }] => Some(body),
            _ => None,
        }
    }

    pub fn is_set(&self) -> bool {
        matches!(self.body(), Some(From::Set(..)))
    }

    pub fn is_values(&self) -> bool {
        matches!(self.body(), Some(From::Values(_)))
    }

    /// Shows each entry of FROM and each part of its expressions to somebody who can change them, also those of the
    /// queries in it.
    pub fn each(&mut self, show: &mut dyn FnMut(Part)) {
        self.with.queries.iter_mut().for_each(|it| it.query.each(show));
        let mut items = Vec::new();
        for item in &mut self.items {
            match item {
                Item::All(_) => {}
                Item::AllOf(table) => show(Part::Table(table)),
                Item::Expr(expr, _) => items.push(expr),
            }
        }
        let orders = self.distinct_on.iter_mut().chain(&mut self.order).map(|it| &mut it.expr);
        let clauses = [&mut self.filter, &mut self.having, &mut self.limit, &mut self.offset];
        let clauses = clauses.into_iter().flatten().chain(&mut self.group);
        let windows = self.windows.iter_mut().flat_map(|(_, spec)| spec.expressions());
        items.into_iter().chain(orders).chain(clauses).chain(windows).for_each(|expr| expr.each_inside(show));
        self.from.iter_mut().for_each(|join| join.each(show));
    }
}

/// What a query is made of
pub enum Part<'p> {
    Source(&'p mut Source),
    Expr(&'p mut Expr),
    /// The name in front of `.*`
    Table(&'p mut Name),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// `*`, whose name is only there for its place
    All(Name),
    /// `t.*`
    AllOf(Name),
    /// With `AS name`, or without one
    Expr(Expr, Option<Name>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Join {
    pub kind: JoinKind,
    pub source: Source,
    pub on: On,
}

impl Join {
    /// A source that others can be joined with
    pub fn first(source: Source) -> Join {
        Join { kind: JoinKind::Comma, source, on: On::Nothing }
    }

    fn each(&mut self, show: &mut dyn FnMut(Part)) {
        show(Part::Source(&mut self.source));
        if let On::True(on) = &mut self.on {
            on.each_inside(show);
        }
        match &mut self.source.from {
            From::Table(_) => {}
            From::Call(call, _) | From::Record(call, _) => {
                call.args.iter_mut().for_each(|arg| arg.each_inside(show));
            }
            From::Query(select) | From::Lateral(select) => select.each(show),
            From::Set(_, _, selects) => selects.iter_mut().for_each(|select| select.each(show)),
            From::Values(rows) => rows.iter_mut().flatten().for_each(|expr| expr.each_inside(show)),
            From::Joined(joins) => joins.iter_mut().for_each(|join| join.each(show)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JoinKind {
    /// Joins like CROSS, but the ON of a join behind it sees nothing before it.
    Comma,
    Cross,
    Inner,
    Left,
    Right,
    Full,
}

/// Which rows a join puts together
#[derive(Clone, Debug, PartialEq)]
pub enum On {
    /// Each with each, as a comma and CROSS JOIN do
    Nothing,
    True(Expr),
    /// `USING (a, b) AS name`: those that have the same in these columns
    Using(Vec<Name>, Option<Name>),
    /// `NATURAL`: those that have the same in all columns whose names are on both sides
    Natural,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub from: From,
    pub alias: Option<Name>,
    /// Other names for its first columns, behind the alias
    pub columns: Vec<Name>,
}

impl Source {
    /// One without an alias
    pub fn of(from: From) -> Source {
        Source { from, alias: None, columns: Vec::new() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum From {
    /// A table, or a query of a WITH if it has no schema in front of it
    Table(Name),
    /// `generate_series(1, 10)`, or any other function. The flag is for WITH ORDINALITY.
    Call(Box<Call>, bool),
    /// `json_to_record(j)` and the like, whose columns and their types stand behind the alias
    Record(Box<Call>, Vec<(Name, Type)>),
    /// `(SELECT ...)`
    Query(Box<Select>),
    /// `LATERAL (SELECT ...)`, which can use the columns of what stands before it. A function can too, without the word.
    Lateral(Box<Select>),
    /// `SELECT ... UNION SELECT ...`, or with ALL if the flag is set
    Set(SetKind, bool, Vec<Select>),
    /// `VALUES (1, 'a'), (2, 'b')`
    Values(Vec<Vec<Expr>>),
    /// `(a JOIN b ON ...)`
    Joined(Vec<Join>),
}

/// What puts the rows of queries together
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SetKind {
    Union,
    Intersect,
    Except,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Order {
    /// A plain number is a place in the select list, and a plain name can be one of its names.
    pub expr: Expr,
    pub descending: bool,
    /// `None` is last if ascending and first if descending.
    pub nulls_first: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub node: Node,
    /// The byte offset where PostgreSQL would point for an error: an operator, or the first word
    pub at: usize,
}

impl PartialEq for Expr {
    fn eq(&self, other: &Expr) -> bool {
        self.node == other.node
    }
}

impl Expr {
    /// Shows each part of it to somebody who can change that. It leaves out what is in subqueries.
    pub fn each(&mut self, show: &mut dyn FnMut(&mut Expr)) {
        show(self);
        let parts: Vec<&mut Expr> = match &mut self.node {
            Node::Not(one)
            | Node::Prefix(_, one)
            | Node::QualifiedPrefix(_, one)
            | Node::IsNull(one, _)
            | Node::IsBool(one, ..) => vec![one],
            Node::NamedCast(one, _)
            | Node::Cast(one, _)
            | Node::InQuery(one, ..)
            | Node::Collate(one, _)
            | Node::Field(one, _) => vec![one],
            Node::Binary(_, one, two) | Node::IsDistinct(one, two, _) => vec![one, two],
            Node::Any(_, one, two, _) => vec![one, two],
            Node::Between(one, two, three, _) => vec![one, two, three],
            Node::In(one, list, _) => iter::once(&mut **one).chain(list).collect(),
            Node::Case(operand, arms, otherwise) => {
                let arms = arms.iter_mut().flat_map(|arm| [&mut arm.test, &mut arm.value]);
                operand.as_deref_mut().into_iter().chain(arms).chain(otherwise.as_deref_mut()).collect()
            }
            Node::Call(call) => {
                let order = call.order.iter_mut().map(|entry| &mut entry.expr);
                let keys = call.over.as_deref_mut().into_iter().flat_map(Window::expressions);
                call.args.iter_mut().chain(order).chain(&mut call.filter).chain(keys).collect()
            }
            Node::Array(all) | Node::Row(all) => all.iter_mut().collect(),
            Node::At(array, all) => {
                let bounds = all.iter_mut().flat_map(|it| match it {
                    Subscript::Entry(at) => [Some(at), None],
                    Subscript::Part(first, last) => [first.as_mut(), last.as_mut()],
                });
                iter::once(&mut **array).chain(bounds.flatten()).collect()
            }
            Node::Null | Node::Bool(_) | Node::Int(_) | Node::Decimal(_) | Node::Bits(_) | Node::Text(_) => Vec::new(),
            Node::Param(_) | Node::Column(..) | Node::Query(_) | Node::Exists(_) | Node::ArrayQuery(_) => Vec::new(),
        };
        parts.into_iter().for_each(|part| part.each(show));
    }

    /// The same with what is in subqueries
    fn each_inside(&mut self, show: &mut dyn FnMut(Part)) {
        self.each(&mut |part| {
            if let Node::Query(select) | Node::Exists(select) | Node::InQuery(_, select, _) | Node::ArrayQuery(select) =
                &mut part.node
            {
                select.each(show);
            }
            show(Part::Expr(part));
        });
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Null,
    Bool(bool),
    /// An integer literal, with a minus before it if there is one. One too large for an i64 is a `Decimal`.
    Int(i64),
    /// A literal with a point or an exponent, as it was written but without `_`. It can have a minus too.
    Decimal(String),
    /// A bit string with its binary or hexadecimal prefix.
    Bits(String),
    /// A quoted literal, whose type depends on where it stands
    Text(String),
    /// `$1` is 1.
    Param(usize),
    /// A column, with its table if that was written
    Column(Option<Box<Name>>, Name),
    Not(Box<Expr>),
    /// A prefix operator such as `-x`, `~x` or `|/ x`
    Prefix(Math, Box<Expr>),
    /// A prefix operator written as `OPERATOR(pg_catalog.|/) x`
    QualifiedPrefix(Math, Box<Expr>),
    Binary(Binary, Box<Expr>, Box<Expr>),
    /// `IS NULL`, or `IS NOT NULL` if the flag is set
    IsNull(Box<Expr>, bool),
    /// IS TRUE, FALSE or UNKNOWN, with NOT if the last flag is set.
    IsBool(Box<Expr>, Option<bool>, bool),
    /// `IS DISTINCT FROM`, or `IS NOT DISTINCT FROM` if the flag is set
    IsDistinct(Box<Expr>, Box<Expr>, bool),
    /// `IN`, or `NOT IN` if the flag is set
    In(Box<Expr>, Vec<Expr>, bool),
    /// `x BETWEEN low AND high`, or NOT if the flag is set
    Between(Box<Expr>, Box<Expr>, Box<Expr>, bool),
    /// `CASE operand WHEN .. THEN .. ELSE .. END`
    Case(Option<Box<Expr>>, Vec<Arm>, Option<Box<Expr>>),
    NamedCast(Box<Expr>, Name),
    Cast(Box<Expr>, Type),
    /// `COLLATE "C"`. Every text has that order here, so it changes nothing.
    Collate(Box<Expr>, Name),
    Call(Box<Call>),
    /// `(SELECT ...)` as a value
    Query(Box<Select>),
    Exists(Box<Select>),
    /// `IN (SELECT ...)`, or `NOT IN` if the flag is set
    InQuery(Box<Expr>, Box<Select>, bool),
    /// `x < ANY (...)`, or ALL if the flag is set. Behind it is a query or an array.
    Any(Binary, Box<Expr>, Box<Expr>, bool),
    /// `ARRAY[1, 2]`
    Array(Vec<Expr>),
    Row(Vec<Expr>),
    /// `ARRAY(SELECT ...)`
    ArrayQuery(Box<Select>),
    /// `a[1]`, `a[1:2]` and `a[1][2]`
    At(Box<Expr>, Vec<Subscript>),
    /// `(f(a)).b`
    Field(Box<Expr>, Name),
}

/// What stands in brackets behind an array
#[derive(Clone, Debug, PartialEq)]
pub enum Subscript {
    Entry(Expr),
    /// `[1:2]`, where each bound can be left out
    Part(Option<Expr>, Option<Expr>),
}

/// `WHEN test THEN value`
#[derive(Clone, Debug)]
pub struct Arm {
    pub test: Expr,
    pub value: Expr,
    /// Where `WHEN` is. PostgreSQL points there if it can't compare the operand with the test.
    pub at: usize,
}

impl PartialEq for Arm {
    fn eq(&self, other: &Arm) -> bool {
        self.test == other.test && self.value == other.value
    }
}

#[derive(Clone, Debug, Default)]
pub struct Window {
    pub at: usize,
    pub base: Option<Name>,
    /// OVER w takes the frame too, whereas OVER (w) makes a copy.
    pub direct: bool,
    pub partition: Vec<Expr>,
    pub order: Vec<Order>,
    pub frame: Option<Box<Frame<Expr>>>,
}

impl PartialEq for Window {
    fn eq(&self, other: &Self) -> bool {
        self.base == other.base
            && self.direct == other.direct
            && self.partition == other.partition
            && self.order == other.order
            && self.frame == other.frame
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame<T> {
    pub mode: FrameMode,
    pub exclude: Exclude,
    pub start: Bound<T>,
    pub end: Bound<T>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrameMode {
    Rows,
    Range,
    Groups,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Exclude {
    NoOthers,
    Current,
    Group,
    Ties,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Bound<T> {
    Preceding(Option<T>),
    Current,
    Following(Option<T>),
}

impl<T> Bound<T> {
    pub fn offset(&mut self) -> Option<&mut T> {
        match self {
            Self::Preceding(n) | Self::Following(n) => n.as_mut(),
            Self::Current => None,
        }
    }
}

impl Window {
    fn expressions(&mut self) -> impl Iterator<Item = &mut Expr> {
        let bounds = self.frame.iter_mut().flat_map(|f| [f.start.offset(), f.end.offset()]).flatten();
        self.partition.iter_mut().chain(self.order.iter_mut().map(|key| &mut key.expr)).chain(bounds)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub name: Name,
    pub args: Vec<Expr>,
    /// The names of the last arguments, as in `make_interval(days => 1)`
    pub names: Vec<Name>,
    /// `count(*)`
    pub star: bool,
    /// `count(DISTINCT x)`
    pub distinct: bool,
    /// `string_agg(x, ', ' ORDER BY y)`
    pub order: Vec<Order>,
    /// `count(*) FILTER (WHERE x)`
    pub filter: Option<Expr>,
    pub ignore_nulls: Option<bool>,
    pub over: Option<Box<Window>>,
}

impl Call {
    pub fn new(name: Name, args: Vec<Expr>) -> Call {
        Call {
            name,
            args,
            names: Vec::new(),
            star: false,
            distinct: false,
            order: Vec::new(),
            filter: None,
            ignore_nulls: None,
            over: None,
        }
    }

    /// Whether it has nothing but arguments without names
    pub fn is_plain(&self) -> bool {
        self.over.is_none()
            && self.ignore_nulls.is_none()
            && !self.star
            && !self.distinct
            && self.order.is_empty()
            && self.filter.is_none()
            && self.names.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Binary {
    Or,
    And,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    /// `||`
    Concat,
    /// `@>`
    Contains,
    /// `<@`
    Within,
    /// `&&`
    Overlaps,
    Adjacent,
    /// `~`, with a `!` in front if the first flag is set, and with a `*` behind it if the second one is
    Match(bool, bool),
    Similar(bool),
    /// `LIKE`, with NOT if the first flag is set, and `ILIKE` if the second one is. As a sign it is `~~`, like `Match`.
    Like(bool, bool),
    /// `->` and all others that only JSON has
    Json(json::Act),
    /// `+`, `&` and all others that calculate
    Math(Math),
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeMove {
    Rename(Name),
    SetSchema(Name),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Attribute {
    Add(Name, Type),
    Rename(Name, Name),
    Change(Name, Type),
}

#[derive(Clone, Debug, PartialEq)]
pub enum EnumAction {
    Move(TypeMove),
    Create(Vec<String>),
    Add(String, Option<(bool, String)>),
    Rename(String, String),
    Drop(bool),
}
