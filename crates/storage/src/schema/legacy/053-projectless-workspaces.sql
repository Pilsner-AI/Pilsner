ALTER TABLE workspaces ALTER COLUMN project_id DROP NOT NULL;

CREATE TRIGGER projectless_workspace_directory BEFORE INSERT ON workspaces
WHEN NEW.project_id IS NULL AND (NEW.kind <> 'directory' OR NEW.background <> 0
  OR json_type(NEW.metadata,'$.projectlessIdentity') IS NOT 'object')
BEGIN
  SELECT RAISE(ABORT, 'projectless workspace must be a foreground directory');
END;

CREATE TRIGGER projectless_workspace_binding BEFORE UPDATE OF project_id,cwd,kind,background ON workspaces
WHEN (OLD.project_id IS NULL OR NEW.project_id IS NULL)
  AND (NEW.project_id IS NOT OLD.project_id OR NEW.cwd <> OLD.cwd
    OR NEW.kind <> OLD.kind OR NEW.background <> OLD.background)
BEGIN
  SELECT RAISE(ABORT, 'projectless workspace binding cannot change');
END;

CREATE TRIGGER projectless_workspace_identity BEFORE UPDATE OF metadata ON workspaces
WHEN OLD.project_id IS NULL
  AND json_extract(NEW.metadata,'$.projectlessIdentity') IS NOT json_extract(OLD.metadata,'$.projectlessIdentity')
BEGIN
  SELECT RAISE(ABORT, 'projectless directory identity cannot change');
END;

CREATE UNIQUE INDEX projectless_workspace_path ON workspaces(cwd) WHERE project_id IS NULL;

CREATE TRIGGER projectless_excludes_new_projects BEFORE INSERT ON projects
WHEN EXISTS (
  SELECT 1 FROM workspaces w WHERE w.project_id IS NULL AND (
    w.cwd=NEW.root OR instr(w.cwd,rtrim(NEW.root,'/')||'/')=1 OR instr(NEW.root,w.cwd||'/')=1
  )
)
BEGIN
  SELECT RAISE(ABORT, 'project overlaps a folder workspace');
END;

CREATE TRIGGER projectless_excludes_new_project_workspaces BEFORE INSERT ON workspaces
WHEN NEW.project_id IS NOT NULL AND EXISTS (
  SELECT 1 FROM workspaces w WHERE w.project_id IS NULL AND (
    w.cwd=NEW.cwd OR instr(w.cwd,rtrim(NEW.cwd,'/')||'/')=1 OR instr(NEW.cwd,w.cwd||'/')=1
  )
)
BEGIN
  SELECT RAISE(ABORT, 'workspace overlaps a folder workspace');
END;

UPDATE host SET min_reader=53;
PRAGMA user_version=53;
