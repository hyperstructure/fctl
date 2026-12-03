-- Who paused an autopilot: 'itself' (`fctl autopilot pause`, done or
-- waiting for people), 'fctl' (which can't run it, saying why) or 'person'
-- (paused_by, NULL once their account is gone). People read them
-- differently, and its own session's message box asks whether a message
-- wakes it (`SendMessageRequest.wake_autopilot`). NULL for pauses whose
-- log didn't say.
ALTER TABLE autopilots ADD COLUMN pauser TEXT;

-- Those paused now, as their log says: the entry has the pause's time.
UPDATE autopilots SET pauser = CASE
  WHEN paused_by IS NOT NULL THEN 'person'
  WHEN EXISTS (
    SELECT 1 FROM autopilot_log l
    WHERE l.project_id = autopilots.project_id AND l.kind = 'state'
      AND l.at = autopilots.paused_at AND l.text LIKE 'It paused itself%'
  ) THEN 'itself'
  WHEN EXISTS (
    SELECT 1 FROM autopilot_log l
    WHERE l.project_id = autopilots.project_id AND l.kind = 'state'
      AND l.at = autopilots.paused_at AND l.text LIKE 'fctl paused it%'
  ) THEN 'fctl'
  WHEN EXISTS (
    SELECT 1 FROM autopilot_log l
    WHERE l.project_id = autopilots.project_id AND l.kind = 'state'
      AND l.at = autopilots.paused_at
      AND (l.text LIKE '{who} paused it%' OR l.text LIKE 'Paused: %')
  ) THEN 'person'
END
WHERE state = 'paused';
