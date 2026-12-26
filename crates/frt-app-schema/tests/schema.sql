-- Tasks of several lists. The app moves a task by giving it another `pos`.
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
    notes    TEXT,
    PRIMARY KEY (space, id),
    CONSTRAINT one_name UNIQUE (space, name)
);

CREATE TABLE events (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    at       TIMESTAMP NOT NULL,
    what     VARCHAR(20) NOT NULL DEFAULT 'it''s new',
    PRIMARY KEY (space, id)
) WITH (sync = 'merge:set', large = true);

CREATE TABLE "Windows" (name TEXT PRIMARY KEY, width INT UNIQUE) WITH (sync = 'none');
