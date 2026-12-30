CREATE TABLE tasks (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    title    VARCHAR(40) NOT NULL,
    done     BOOLEAN NOT NULL DEFAULT FALSE,
    owner    BIGINT UNSIGNED,
    points   INTEGER,
    PRIMARY KEY (space, id)
);

CREATE TABLE names (
    space    BIGINT UNSIGNED,
    person   BIGINT UNSIGNED,
    name     VARCHAR(40) NOT NULL,
    UNIQUE (space, name),
    PRIMARY KEY (space, person)
);
