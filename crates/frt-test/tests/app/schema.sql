CREATE TABLE tasks (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    title    VARCHAR(200) NOT NULL,
    done     BOOLEAN NOT NULL DEFAULT FALSE,
    owner    BIGINT UNSIGNED,
    points   BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (space, id)
);

CREATE TABLE names (
    space    BIGINT UNSIGNED,
    person   BIGINT UNSIGNED,
    name     VARCHAR(100) NOT NULL,
    UNIQUE (space, name),
    PRIMARY KEY (space, person)
);
