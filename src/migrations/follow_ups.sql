CREATE TABLE follow_ups (
    ticket_id TEXT NOT NULL REFERENCES tickets(id),
    follow_up_ticket_id TEXT NOT NULL,
    stage TEXT NOT NULL,
    ticket_key TEXT,
    url TEXT,
    reason TEXT NOT NULL,
    PRIMARY KEY (ticket_id, follow_up_ticket_id),
    CHECK (ticket_id != follow_up_ticket_id)
);
PRAGMA user_version = 23;
