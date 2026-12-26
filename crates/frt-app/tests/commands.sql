-- The tables for the tests of commands with a real store.
CREATE TABLE tasks (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    title    VARCHAR(100) NOT NULL,
    done     BOOLEAN NOT NULL DEFAULT FALSE,
    owner    BIGINT UNSIGNED,
    votes    BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (space, id),
    UNIQUE (space, title)
);

CREATE TABLE history (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    task     BIGINT UNSIGNED NOT NULL,
    who      BIGINT UNSIGNED,
    note     VARCHAR(100),
    PRIMARY KEY (space, id)
);
