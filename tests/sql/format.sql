-- Functions that write a value in another way: in quotes, by format, as digits, and as a sum.

-- A name gets quotes if it needs them, and each word that PostgreSQL has a use for does.
SELECT quote_ident('city'), quote_ident('City'), quote_ident('two words'), quote_ident('a"b'), quote_ident('é'), quote_ident(''),
  quote_ident('_a1'), quote_ident('1a'), quote_ident('a$'), quote_ident('a '::char(4)), quote_ident(NULL);
CREATE TABLE word (word text);
INSERT INTO word SELECT split_part(translate('abort absent absolute access action add admin after aggregate all also alter always analyse analyze and any array as
asc asensitive assertion assignment asymmetric at atomic attach attribute authorization backward before begin between
bigint binary bit boolean both breadth by cache call called cascade cascaded case cast catalog chain char character
characteristics check checkpoint class close cluster coalesce collate collation column columns comment comments commit
committed compression concurrently conditional configuration conflict connection constraint constraints content
continue conversion copy cost create cross csv cube current current_catalog current_date current_role current_schema
current_time current_timestamp current_user cursor cycle data database day deallocate dec decimal declare default
defaults deferrable deferred definer delete delimiter delimiters depends depth desc detach dictionary disable discard
distinct do document domain double drop each else empty enable encoding encrypted end enforced enum error escape event
except exclude excluding exclusive execute exists explain expression extension external extract false family fetch
filter finalize first float following for force foreign format forward freeze from full function functions generated
global grant granted greatest group grouping groups handler having header hold hour identity if ilike immediate
immutable implicit import in include including increment indent index indexes inherit inherits initially inline inner
inout input insensitive insert instead int integer intersect interval into invoker is isnull isolation join json
json_array json_arrayagg json_exists json_object json_objectagg json_query json_scalar json_serialize json_table
json_value keep key keys label language large last lateral leading leakproof least left level like limit listen load
local localtime localtimestamp location lock locked logged mapping match matched materialized maxvalue merge
merge_action method minute minvalue mode month move name names national natural nchar nested new next nfc nfd nfkc
nfkd no none normalize normalized not nothing notify notnull nowait null nullif nulls numeric object objects of off
offset oids old omit on only operator option options or order ordinality others out outer over overlaps overlay
overriding owned owner parallel parameter parser partial partition passing password path period placing plan plans
policy position preceding precision prepare prepared preserve primary prior privileges procedural procedure procedures
program publication quote quotes range read real reassign recursive ref references referencing refresh reindex
relative release rename repeatable replace replica reset restart restrict return returning returns revoke right role
rollback rollup routine routines row rows rule savepoint scalar schema schemas scroll search second security select
sequence sequences serializable server session session_user set setof sets share show similar simple skip smallint
snapshot some source sql stable standalone start statement statistics stdin stdout storage stored strict string strip
subscription substring support symmetric sysid system system_user table tables tablesample tablespace target temp
template temporary text then ties time timestamp to trailing transaction transform treat trigger trim true truncate
trusted type types uescape unbounded uncommitted unconditional unencrypted union unique unknown unlisten unlogged
until update user using vacuum valid validate validator value values varchar variadic varying verbose version view
views virtual volatile when where whitespace window with within without work wrapper write xml xmlattributes xmlconcat
xmlelement xmlexists xmlforest xmlnamespaces xmlparse xmlpi xmlroot xmlserialize xmltable year yes zone', E'\n', ' '), ' ', at) FROM generate_series(1, 494) AS at;
SELECT left(word, 1), count(*), string_agg(word, ' ') FROM word WHERE quote_ident(word) <> word GROUP BY 1 ORDER BY 1;

-- A literal has two quotes for one, and an E if there is a backslash. Any type can become one.
SELECT quote_literal('it''s'), quote_literal('a\b'), quote_literal(''), quote_literal(1.50), quote_literal(true), quote_literal('2024-02-29'::date),
  quote_literal('a '::char(4)), quote_literal('\x01'::bytea), quote_literal(NULL) IS NULL;
SELECT quote_nullable('it''s'), quote_nullable(5), quote_nullable(NULL), quote_nullable('NULL'), quote_nullable(NULL::int);
SELECT quote_literal('a', 'b');

-- format puts the others where a % stands: as they are, as a name or as a literal.
SELECT format('Hello %s, %s%%', 'world', 100), format('INSERT INTO %I VALUES (%L, %L)', 'My table', 'it''s', NULL), format('%s|%s', NULL, true);
SELECT format('%s %L %I', 'a'::char(3), 'a'::char(3), 'a'::char(3)), format('%s', '\x01'::bytea), format('%L', 1.50), format('plain'), format('');
SELECT format(NULL), format(NULL, 1), format('a %s'::char(6), 1), format('%s'::varchar, 1), format('%s'::name, 1);

-- A number and a $ say which one. The next % without them goes on behind that.
SELECT format('%2$s %1$s', 'a', 'b'), format('%2$s %s', 'a', 'b', 'c'), format('%1$s %1$s %s', 'a', 'b'), format('%s', 'a', 'b');

-- A width counts characters. Blanks fill it on the left, or on the right behind a minus.
SELECT format('|%5s|%-5s|%5L|%-5I|', 'ab', 'ab', NULL, 'A'), format('|%2$-5s|%1$5s|', 'é', '日本'), format('|%1s|%0s|%05s|%--3s|', 'abc', 'a', 'b', 'c');
SELECT format('%1000s', 'a') = lpad('a', 1000), length(format('%-1000s', 'é'));

SELECT format('%s %s', 'a');
SELECT format('%2147483647$s', 'a');
SELECT format('%');
SELECT format('%1$');
SELECT format('%5');
SELECT format('%x', 'a');
SELECT format('%1$é', 'a');
SELECT format('%5-s', 'a');
SELECT format('%1$5$s', 'a');
SELECT format('%5%', 'a');
SELECT format('%0$s', 'a');
SELECT format('%2147483648s', 'a');
SELECT format('%2147483648$s', 'a');
SELECT format('%I', NULL);
SELECT format(1);
SELECT format();
SELECT concat_ws(', '::char(3), 1, NULL, 'a'::char(3)), concat_ws(NULL, 1), concat_ws('', NULL), concat_ws('-', 1, 2, 3, 4);

SELECT bit_length('héllo'), bit_length('ab '::char(5)), bit_length('\x0102'::bytea), bit_length(''), bit_length(NULL);
SELECT to_hex(255), to_hex(-1), to_hex(-1::bigint), to_hex(2147483648), to_hex(0), to_hex(NULL::int);
SELECT to_hex(1::smallint);
SELECT to_hex(1.5);

-- Each character gets the one at the same place, and goes if there is none. The first place counts.
SELECT translate('12345', '143', 'ax'), translate('aabbcc', 'aab', 'xyz'), translate('héllo', 'él', 'e1'), translate('abc', 'abc', ''), translate('abc', '', 'x'),
  translate('', 'a', 'b'), translate('a', NULL, 'b');

-- overlay replaces as many characters as it puts there, or as many as FOR says.
SELECT overlay('abcdef' PLACING 'XY' FROM 3), overlay('abcdef' PLACING 'XY' FROM 3 FOR 0), overlay('abcdef' PLACING 'XY' FROM 3 FOR 99), overlay('héllo' PLACING 'é' FROM 1 FOR 1),
  overlay('abcdef' PLACING 'éé' FROM 2), overlay('abcdef', 'XY', 3), overlay('abcdef', 'XY', 3, 1), overlay('abc' PLACING 'X' FROM 9), overlay('abcdef' PLACING 'X' FROM 4 FOR -2), overlay('abc' PLACING 'X' FROM 1 FOR NULL);
SELECT overlay('abc' PLACING 'X' FROM 0);
SELECT overlay('abc' PLACING 'X' FROM 2147483647);
SELECT overlay('abc' PLACING 'X');
SELECT overlay('abc' PLACING 'X' FOR 1);
SELECT overlay('abc', 'X');

-- Bytes as digits, and back again. A line of base64 has 76 of them.
SELECT encode('\x00ff10'::bytea, 'hex'), encode('\x00ff10'::bytea, 'HEX'), encode('', 'hex'), encode(NULL, 'hex'), encode('a', NULL);
SELECT encode('', 'base64'), encode('a', 'base64'), encode('ab', 'base64'), encode('abc', 'base64'), encode('\xfffefdfcfbfa'::bytea, 'Base64');
SELECT encode(repeat('a', 56)::bytea, 'base64'), encode(repeat('b', 57)::bytea, 'base64'), encode(repeat('c', 58)::bytea, 'base64'), length(encode(repeat('d', 114)::bytea, 'base64'));
SELECT encode('\x00017f80ff5c41'::bytea, 'escape'), decode('\000\001\177\200\377\\A', 'escape'), decode('é', 'escape');
SELECT decode('00ff10', 'hex'), decode(' 00 FF
10 ', 'hex'), decode('', 'hex'), decode('YWJj', 'base64'), decode('YW Jj
YWI=', 'base64'), decode('', 'base64'), decode('/+8=', 'base64');
-- The first = says how long the rest is.
SELECT decode('YQ==', 'base64'), decode('YWI=YWJj', 'base64'), decode('YQ==YWJj', 'base64'), decode('YWI=====', 'base64'), decode('YW=I', 'base64');
SELECT decode('0', 'hex');
SELECT decode('0g', 'hex');
SELECT decode('0 0', 'hex');
SELECT decode('?', 'base64');
SELECT decode('YWé=', 'base64');
SELECT decode('=', 'base64');
SELECT decode('Y===', 'base64');
SELECT decode('YWI', 'base64');
SELECT decode('YWJjYQ=', 'base64');
SELECT decode('\1', 'escape');
SELECT decode('\400', 'escape');
SELECT encode('a', 'base32');
SELECT decode('a', '');
SELECT encode('a'::text, 'hex');

-- The sums of the texts in RFC 1321
SELECT md5(''), md5('a'), md5('abc'), md5('message digest'), md5('abcdefghijklmnopqrstuvwxyz');
SELECT md5('ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789'), md5(repeat('1234567890', 8)), md5('\x00ff'::bytea), md5('é'), md5('a '::char(2)), md5(NULL);
-- Those of FIPS 180-4
SELECT sha224('abc'), sha256('abc');
SELECT sha384('abc'), sha512('abc');
SELECT sha224('abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq'), sha256('abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq');
SELECT sha384('abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu');
SELECT sha512('abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu');
-- And of every length up to some blocks
SELECT md5(string_agg(md5(repeat('a', n)), '')), md5(string_agg(sha224(repeat('a', n)::bytea)::text, '')), md5(string_agg(sha256(repeat('a', n)::bytea)::text, '')) FROM generate_series(0, 200) AS n;
SELECT md5(string_agg(sha384(repeat('a', n)::bytea)::text, '')), md5(string_agg(sha512(repeat('a', n)::bytea)::text, '')) FROM generate_series(0, 300) AS n;
SELECT sha256(''), md5(sha512('')), sha256(NULL);
SELECT sha256('abc'::text);
SELECT md5(1);
