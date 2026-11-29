ALTER TABLE api_requests ADD COLUMN sensitive_query_params TEXT NOT NULL DEFAULT '[]';
UPDATE api_requests SET sensitive_query_params = '[]' WHERE sensitive_query_params IS NULL;
