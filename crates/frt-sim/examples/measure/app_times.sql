-- The tables of app_times.rs.
CREATE TABLE tasks (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    list     BIGINT UNSIGNED NOT NULL,
    title    VARCHAR(100) NOT NULL,
    done     BOOLEAN NOT NULL,
    votes    BIGINT NOT NULL,
    PRIMARY KEY (space, id)
);

CREATE TABLE lists (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    name     VARCHAR(100) NOT NULL,
    PRIMARY KEY (space, id)
);
