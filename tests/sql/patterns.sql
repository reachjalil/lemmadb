-- Alternation, character classes and repetition have to agree on the longest match.
SELECT 'def123' ~ '^(abc|def)[[:digit:]]+$', 'ab' !~ '^[^a]', 'AB' ~* '^[a-z]+$';
SELECT 'ab' SIMILAR TO '(a|x)%', 'ax' NOT SIMILAR TO 'a_', 'ax' SIMILAR TO 'a.*', '^A' SIMILAR TO '^A';
SELECT 'a' ~ '[', 'a' SIMILAR TO '[';
SELECT 'a' SIMILAR TO '[';
SELECT 'a' ~ '[z-a]';
SELECT 'a' ~ '[[:bad:]]';
SELECT 'a' ~ '(a';
SELECT 'a' ~ '*';
SELECT regexp_count('ababab', 'a|ab'), regexp_count('aé', ''), regexp_count('xx','z');
SELECT regexp_replace('ab1ab2','ab[0-9]','X','g'), regexp_replace('ab','',':','g');
SELECT regexp_substr('xy23é4','[0-9]+'), substring('test345' from '[0-9]+'), substring('abc','2');
SELECT NULL::text ~ 'x', regexp_replace(NULL,'z',''), regexp_substr('xxx','y');
