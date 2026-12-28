-- IS UNKNOWN checks booleans, including a parameter or an untyped literal.
SELECT t, t IS UNKNOWN, t IS NOT UNKNOWN FROM (VALUES (true), (false), (NULL)) AS v(t);
SELECT NULL IS UNKNOWN, 'true' IS NOT UNKNOWN;
SELECT 1 IS UNKNOWN;
SELECT 1 IS NOT UNKNOWN;
SELECT U&'M\00FCnchen', U&'\+01F642', U&'A\\B', U&'it''s';
SELECT U&'\D83D\DE42';
SELECT U&'\006';
SELECT U&'\0000';
SELECT U&'\D800';
SELECT U&'\DC00';
SELECT U&'\+110000';
