CREATE TABLE documents (id integer PRIMARY KEY, title text NOT NULL);
INSERT INTO documents SELECT g, 'document ' || g FROM generate_series(1, 500) g;
CREATE ROLE reporting NOLOGIN;
GRANT SELECT ON documents TO reporting;
CREATE DATABASE docs_audit;
