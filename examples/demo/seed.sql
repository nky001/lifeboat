-- 1,200 made-up books, added steadily from 2017 onwards.
CREATE TABLE books (
    id integer PRIMARY KEY,
    title text NOT NULL,
    added_on date NOT NULL
);
INSERT INTO books
SELECT n, 'Book ' || n, DATE '2017-01-01' + (n * 3)
FROM generate_series(1, 1200) AS n;
