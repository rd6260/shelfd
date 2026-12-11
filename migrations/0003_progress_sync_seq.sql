-- Sync cursor for GET /progress: a server-side change counter. Filtering on the
-- client's updated_at would miss a write uploaded late with an older reading time.
-- Every applied write takes MAX(sync_seq) + 1 while holding SQLite's write lock,
-- so sequence order is commit order.
ALTER TABLE progress ADD COLUMN sync_seq INTEGER NOT NULL DEFAULT 0;
UPDATE progress SET sync_seq = 1;
DROP INDEX progress_user_updated;
CREATE INDEX progress_user_seq ON progress (user_id, sync_seq);
