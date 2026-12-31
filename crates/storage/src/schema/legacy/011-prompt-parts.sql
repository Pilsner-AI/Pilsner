ALTER TABLE queue ADD COLUMN attachments TEXT NOT NULL DEFAULT '[]'
    CHECK(json_valid(attachments) AND json_type(attachments)='array');
-- Keep the private bytes off the hot queue-listing path. Their lifetime is
-- tied to the durable row, including withdrawal, completion and recovery.
CREATE TABLE queue_images (
    message_id TEXT PRIMARY KEY REFERENCES queue(id) ON DELETE CASCADE,
    image_count INTEGER NOT NULL CHECK(image_count BETWEEN 1 AND 8),
    images TEXT NOT NULL CHECK(json_valid(images) AND json_type(images)='array'
        AND json_array_length(images)=image_count)
) WITHOUT ROWID;
UPDATE host SET min_reader=11;
PRAGMA user_version=11;
