-- An autopilot that paused itself (`fctl autopilot pause`), done or
-- waiting for people, rather than one fctl paused: both leave paused_by
-- NULL, and people read them differently. Its own session's message box
-- asks whether a message wakes it (`SendMessageRequest.wake_autopilot`).
ALTER TABLE autopilots ADD COLUMN paused_itself INTEGER NOT NULL DEFAULT 0;

-- Those paused now that paused themselves, as their log says: the entry
-- has the pause's time.
UPDATE autopilots SET paused_itself = 1
WHERE state = 'paused' AND paused_by IS NULL AND EXISTS (
  SELECT 1 FROM autopilot_log l
  WHERE l.project_id = autopilots.project_id AND l.kind = 'state'
    AND l.at = autopilots.paused_at AND l.text LIKE 'It paused itself%'
);
