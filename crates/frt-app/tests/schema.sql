CREATE TABLE tasks (
    space    BIGINT UNSIGNED NOT NULL,
    id       BIGINT UNSIGNED NOT NULL,
    list     BIGINT UNSIGNED,
    title    VARCHAR(100) NOT NULL,
    done     BOOLEAN NOT NULL DEFAULT FALSE,
    due      TIMESTAMP,
    votes    BIGINT NOT NULL DEFAULT 2 + 3,
    pos      DOUBLE PRECISION NOT NULL DEFAULT 0,
    PRIMARY KEY (space, id)
) WITH (sync = 'ordered');

CREATE TABLE lists (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    name     VARCHAR(100) NOT NULL,
    PRIMARY KEY (space, id),
    UNIQUE (space, name)
);

CREATE TABLE events (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    at       TIMESTAMP NOT NULL,
    what     VARCHAR(20) NOT NULL DEFAULT 'it''s new',
    PRIMARY KEY (space, id)
) WITH (sync = 'merge:set', large = true);

-- Every type, with and without NULL, and a name that is a keyword of Rust.
CREATE TABLE kinds (
    name     VARCHAR(20) PRIMARY KEY,
    "type"   INT NOT NULL,
    small    INT DEFAULT -7,
    real     REAL NOT NULL DEFAULT 1.5,
    double   DOUBLE PRECISION DEFAULT 'infinity',
    at       TIMESTAMP DEFAULT '1970-01-01 00:00:01',
    bytes    BYTEA NOT NULL,
    maybe    BYTEA DEFAULT 'ab',
    flag     BOOLEAN
) WITH (sync = 'none');
