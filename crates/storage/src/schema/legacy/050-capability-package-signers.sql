CREATE TABLE capability_package_signers (
    signer TEXT NOT NULL,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    public_key TEXT NOT NULL CHECK(length(public_key)=64)
) STRICT;
CREATE UNIQUE INDEX capability_package_signer_scope
    ON capability_package_signers(signer, COALESCE(workspace_id, ''));
-- Older hosts accepted signature claims without a trusted key.
UPDATE capability_packages SET enabled=0 WHERE trust='signed';
UPDATE capability_packages SET signature=NULL, signer=NULL WHERE trust='explicit';
UPDATE host SET min_reader=50;
PRAGMA user_version=50;
