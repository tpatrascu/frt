-- Columns with names that the generated code could use for itself.
CREATE TABLE settings (
    space    BIGINT UNSIGNED,
    id       BIGINT UNSIGNED,
    value    BIGINT UNSIGNED NOT NULL,
    "row"    BIGINT UNSIGNED NOT NULL,
    self_    BIGINT UNSIGNED NOT NULL,
    column_  BIGINT UNSIGNED NOT NULL DEFAULT 6,
    given    BIGINT UNSIGNED NOT NULL DEFAULT 7,
    PRIMARY KEY (space, id)
);
