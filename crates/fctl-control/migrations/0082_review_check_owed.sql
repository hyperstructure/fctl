-- A review that ended while its check may still say it runs (1): GitHub
-- didn't answer or failed as fctl ended the check, or fctl had no id of
-- the check yet. The hourly job ends it again, as the control plane kept
-- the review, until GitHub takes it or can't for good.
ALTER TABLE reviews ADD COLUMN check_owed INTEGER NOT NULL DEFAULT 0;
CREATE INDEX IF NOT EXISTS reviews_check_owed ON reviews (finished_at) WHERE check_owed = 1;
