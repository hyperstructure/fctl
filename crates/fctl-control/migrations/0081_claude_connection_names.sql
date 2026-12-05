-- A Claude connection's label is the name its person gave it, which goes
-- before its account wherever it is named. Logins were labelled "Claude
-- login" by fctl itself, which would hide their account: they go without.
UPDATE claude_credentials SET label = NULL WHERE kind = 'oauth' AND label = 'Claude login';
