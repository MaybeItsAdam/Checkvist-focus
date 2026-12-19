-- Agent tokens (docs/agent-auth.md): long-lived, revocable bearer tokens a
-- user makes for a developer agent (OpenClaw, Claude Code, Cursor) that
-- can't do the hosted MCP server's OAuth sign-in. Only a SHA-256 of each is
-- kept; the token itself is shown once, when it is made.

CREATE TABLE agent_tokens (
  id UUID PRIMARY KEY,
  account_id UUID NOT NULL,
  -- What the user called it, e.g. "OpenClaw on my PC".
  name TEXT NOT NULL,
  -- Lowercase hex SHA-256 of the whole token, `takt_pat_…` included.
  token_hash TEXT NOT NULL UNIQUE,
  -- The token's first characters, so a list can say which is which.
  prefix TEXT NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  expires_at TIMESTAMPTZ NOT NULL,
  last_used_at TIMESTAMPTZ,
  revoked_at TIMESTAMPTZ
);
CREATE INDEX agent_tokens_account ON agent_tokens(account_id);

ALTER TABLE agent_tokens ENABLE ROW LEVEL SECURITY;
