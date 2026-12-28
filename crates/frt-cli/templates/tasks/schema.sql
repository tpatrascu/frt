-- Everybody in a space sees the same rows. Their devices keep them up to date.
CREATE TABLE tasks (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    title    VARCHAR(200) NOT NULL,
    done     BOOLEAN NOT NULL DEFAULT FALSE,
    owner    BIGINT UNSIGNED,
    PRIMARY KEY (space, id)
);
