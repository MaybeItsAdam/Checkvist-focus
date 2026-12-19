# Agent tokens: connecting developer agents to the hosted MCP server

The hosted MCP server (`takt-mcp`, [`remote-mcp.md`](remote-mcp.md)) signs
assistants in with the Supabase project's OAuth 2.1 server. Dynamic client
registration (DCR) is off, because with it anyone could register a client,
phishing ones included. So each client is registered by hand, and its ID is
typed in with the connector. That works for Claude.ai. It doesn't work for
most developer agents: OpenClaw's MCP client only signs in to servers that
offer DCR (`openclaw mcp login` answers "MCP sign-in could not be started"),
and Claude Code, Cursor and scripts each have their own OAuth quirks. All of
them can send a fixed `Authorization` header, though.

## Options

| | (a) Personal access tokens | (b) Restricted DCR proxy | (c) Device-code flow |
|---|---|---|---|
| What | The user makes a named, expiring token on a Takt page, revokes it there; the agent sends `Authorization: Bearer takt_pat_…`. | `takt-mcp` serves its own `/register`, `/authorize`, `/token` in front of Supabase, and accepts only RFC 8252 loopback redirect URIs (`http://127.0.0.1:*`, `localhost`, `[::1]`) plus an allowlist (claude.ai). A consent screen shows the client's self-declared name **and** its redirect URI. | `takt login` (or the agent) shows a code; the user approves it on a Takt page; the CLI polls for a token. |
| Works with OpenClaw today | **Yes** (static `headers`) | Yes (it does DCR) | No: no MCP client speaks RFC 8628 to a server |
| Works with Claude Code / Cursor | **Yes** (`--header` / `headers`) | Yes | Only through a wrapper |
| New moving parts | One table, three routes, a page | A whole OAuth authorization server: code and refresh-token storage, PKCE, token minting, or proxying Supabase's | A device-code table, polling, a page, and still a token format for the result |
| Phishing | None new. Nothing redirects anywhere; the user copies the token by hand from the real site. | Lower than open DCR: a loopback redirect can only deliver a code to a process on the user's own machine. But the client name is still self-declared, so the consent screen has to lead with the redirect URI. | Device-code phishing is a known attack ("enter this code at …") |
| Leak | A long-lived bearer secret in a config file. Limited by expiry (≤ 1 year, 90 days by default), revocation, a narrow scope, hashing at rest, and a `takt_pat_` prefix secret scanners can match. | Short-lived access tokens, rotating refresh tokens | Like (b) |
| Revocation | Per token, takes effect at once | Per client grant, needs a grants UI | Like (b) |

### Recommendation

**(a) first.** It unblocks every developer agent today and adds the least
attack surface: no redirect handling and no client registration, and a
token can do no more than an OAuth-connected assistant already can. Its one
real weakness, a long-lived secret on disk, is what every developer tool's
API key already is, and the mitigations above bound it.

**(b) later, if wanted.** It gives a one-click sign-in for agents that do
OAuth with DCR (OpenClaw's `auth: "oauth"`, Claude Code's default). Its
safety rests on two things: the loopback-only redirect rule, so a code can
never be sent to an attacker's web server, and a consent screen that shows
the redirect host rather than trusting the client's name. It is worth
building only once (a) shows agents are used enough to justify running an
authorization server. **(c)** adds little on top of (a) for MCP and brings
its own phishing pattern.

## How agent tokens work

- **Made** on <https://takt.maybeitssoftware.co.uk/agent-tokens/> by a
  signed-in user (Supabase sign-in, as on the consent page). The page calls
  the sync server's `POST /v1/tokens`, which only a real Supabase session may
  call; an agent token can't make, list or revoke tokens. The token is
  `takt_pat_` and 64 hex characters (256 bits from the OS's random source).
  It is shown once.
- **Kept** by the sync server (`sync-server/src/tokens.rs`, table
  `agent_tokens`) as a SHA-256 only, with a name, a shown prefix, an expiry
  (1–365 days, 90 by default), when it was last used and when it was
  revoked. An account may hold 20 live tokens. Deleting the account deletes
  them.
- **Checked** by the sync server on every request that carries one
  (`auth::require_user`): known, unrevoked, unexpired. It may then make
  only the requests `takt-mcp` makes as the account's device:
  `GET /v1/account`, `POST /v1/devices`, `POST /v1/push`,
  `GET /v1/changes` (`tokens::agent_may`). Anything else (sharing lists,
  invites, tokens, deleting the account) is `403`. The subscription check
  applies as it does to any device.
- **Used** by `takt-mcp`. A bearer token shaped like an agent token isn't
  checked as a JWT. `takt-mcp` asks the sync server whose it is
  (`GET /v1/account`) and remembers the answer for a minute, then works
  exactly as for an OAuth caller and passes the token on to the sync server
  for every cycle. A revoked token therefore stops working on the next call,
  because that call's sync is refused. Claude.ai's OAuth path is unchanged.
- **Revoked** on the same page (`DELETE /v1/tokens/{id}`).

What a token reaches is what the hosted server offers (`host.rs`): the
`workspace_*` tools, agent instructions and the focus reads, with Takt Sync.
Through the sync server directly it reaches the account's rows as a device
does. That is the same power, in raw form.

## Connecting an agent

1. Make a token at <https://takt.maybeitssoftware.co.uk/agent-tokens/>, named
   after the agent and machine ("OpenClaw on my PC").
2. Keep it out of committed files: put it in an environment variable,
   `TAKT_AGENT_TOKEN` below, or your agent's secret store.
3. Add the server.

**OpenClaw** (on the Gateway host, with `TAKT_AGENT_TOKEN` in the Gateway's
environment):

```sh
openclaw mcp set takt '{"url":"https://mcp.takt.maybeitssoftware.co.uk/mcp","transport":"streamable-http","headers":{"Authorization":"Bearer ${TAKT_AGENT_TOKEN}"}}'
```

which is, in config:

```json5
{
  mcp: {
    servers: {
      takt: {
        url: "https://mcp.takt.maybeitssoftware.co.uk/mcp",
        transport: "streamable-http",
        headers: { Authorization: "Bearer ${TAKT_AGENT_TOKEN}" },
      },
    },
  },
}
```

Leave `auth: "oauth"` unset. OpenClaw ignores static headers while it is on.

**Claude Code:**

```sh
claude mcp add --transport http takt https://mcp.takt.maybeitssoftware.co.uk/mcp \
  --header "Authorization: Bearer $TAKT_AGENT_TOKEN"
```

**Cursor** (`~/.cursor/mcp.json` or the project's `.cursor/mcp.json`):

```json
{
  "mcpServers": {
    "takt": {
      "url": "https://mcp.takt.maybeitssoftware.co.uk/mcp",
      "headers": { "Authorization": "Bearer ${env:TAKT_AGENT_TOKEN}" }
    }
  }
}
```

**Anything else** that speaks MCP Streamable HTTP: `POST` JSON-RPC to
`https://mcp.takt.maybeitssoftware.co.uk/mcp` with that header.

A `401` means the token is unknown, expired or revoked: make a new one. A
tool error saying Takt Sync is needed means the account hasn't got it.

## Making a token without the page

The page is a thin client over the sync server, so a token can also be made
with a Supabase access token from a signed-in session:

```sh
curl -X POST https://api.takt.maybeitssoftware.co.uk/v1/tokens \
  -H "Authorization: Bearer $SUPABASE_ACCESS_TOKEN" -H 'Content-Type: application/json' \
  -d '{"name":"OpenClaw on my PC","expires_in_days":90}'
# GET /v1/tokens lists them; DELETE /v1/tokens/<id> revokes one.
```

## Enabling it (once)

1. Deploy the sync server (`./scripts/deploy_sync_server.sh`). Its migration
   adds `agent_tokens`.
2. Deploy `takt-mcp` (`./scripts/deploy_mcp_server.sh`).
3. Publish the site, so `/agent-tokens/` is served.
4. In Supabase, **Authentication → URL Configuration**: add
   `https://takt.maybeitssoftware.co.uk/agent-tokens/` to the redirect URLs,
   so Google and Apple sign-in can come back to the page. Email sign-in
   works without it. Nothing else in Supabase changes, and DCR stays off.

## Checking it

`cargo test` in `sync-server/` (with `DATABASE_URL`, see its README) covers
making, using, scoping and revoking a token end to end, and the CORS
preflight. `cargo test --manifest-path cli/Cargo.toml --features remote`
covers telling a token from a JWT, remembering a token's account, and
reading an account record.
