-- Cardinal's own records. User accounts live in Supabase; user_id is the Supabase `sub`.
CREATE TABLE IF NOT EXISTS user_spaces (
    user_id        CHAR(36)     NOT NULL PRIMARY KEY,
    coolify_project_uuid VARCHAR(64) NOT NULL,
    created_at     TIMESTAMP    NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS projects (
    id             BIGINT       NOT NULL AUTO_INCREMENT PRIMARY KEY,
    user_id        CHAR(36)     NOT NULL,
    slug           VARCHAR(40)  NOT NULL,
    repo           VARCHAR(200) NOT NULL,
    branch         VARCHAR(200) NOT NULL,
    build_pack     VARCHAR(20)  NOT NULL,
    port           INT          NOT NULL,
    coolify_app_uuid VARCHAR(64) NOT NULL,
    created_at     TIMESTAMP    NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE KEY uq_projects_slug (slug),
    KEY ix_projects_user (user_id),
    KEY ix_projects_repo (repo, branch)
);

CREATE TABLE IF NOT EXISTS deployments (
    id             BIGINT       NOT NULL AUTO_INCREMENT PRIMARY KEY,
    project_id     BIGINT       NOT NULL,
    coolify_deployment_uuid VARCHAR(64) NOT NULL,
    status         VARCHAR(20)  NOT NULL,
    commit_sha     VARCHAR(64)  NULL,
    trigger_kind   VARCHAR(20)  NOT NULL,
    steps_json     TEXT         NULL,
    log            MEDIUMTEXT   NULL,
    created_at     TIMESTAMP    NOT NULL DEFAULT CURRENT_TIMESTAMP,
    finished_at    TIMESTAMP    NULL,
    KEY ix_deployments_project (project_id, id),
    CONSTRAINT fk_deployments_project FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS user_databases (
    id             BIGINT       NOT NULL AUTO_INCREMENT PRIMARY KEY,
    user_id        CHAR(36)     NOT NULL,
    kind           VARCHAR(10)  NOT NULL,
    name           VARCHAR(64)  NOT NULL,
    coolify_uuid   VARCHAR(64)  NULL,
    created_at     TIMESTAMP    NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE KEY uq_user_db (user_id, kind)
);
