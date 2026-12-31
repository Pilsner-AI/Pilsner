-- Include retired rows: rewinding or switching providers does not release
-- the original thread for a second import. Keep the expression in sync with
-- attached_sessions in codex_history.rs.
CREATE INDEX historical_session_ids ON timeline(
    CASE kind
        WHEN 'provider_switch' THEN json_extract(data,'$.fromSessionId')
        WHEN 'session_started' THEN json_extract(data,'$.session_id')
    END
) WHERE kind IN ('provider_switch','session_started');
UPDATE host SET min_reader=24;
PRAGMA user_version=24;
