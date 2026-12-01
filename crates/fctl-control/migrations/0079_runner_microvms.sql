-- The settings of a runner whose host runs sessions in AWS Lambda
-- microVMs (the `lambda` driver, docs/architecture.md#aws-lambda-microvms):
-- its image, roles, size, network and how long it suspends and keeps them
-- (JSON, `fctl_proto::microvm::MicrovmSettings`), which the people who
-- manage the runner set and its host gets as it connects. NULL until
-- someone sets them, and for other runners.
ALTER TABLE runners ADD COLUMN microvm_settings TEXT;

-- When they were last changed, and by whom (NULL: by nobody who stayed).
ALTER TABLE runners ADD COLUMN microvm_settings_at INTEGER;
ALTER TABLE runners ADD COLUMN microvm_settings_by TEXT REFERENCES users(id) ON DELETE SET NULL;
