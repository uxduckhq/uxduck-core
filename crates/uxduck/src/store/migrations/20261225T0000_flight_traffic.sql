CREATE TABLE flight_traffic (
    flight_id TEXT NOT NULL,
    at_us INTEGER NOT NULL,
    picture TEXT,
    PRIMARY KEY (flight_id, at_us)
) STRICT, WITHOUT ROWID;
