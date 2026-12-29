CREATE TABLE IF NOT EXISTS chat_drafts (
    message_id INTEGER PRIMARY KEY REFERENCES chat_messages(id) ON DELETE CASCADE,
    draft_json TEXT NOT NULL
);
