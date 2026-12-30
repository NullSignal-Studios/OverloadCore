# Security Policy

## Supported versions

| Version | Supported |
| --- | --- |
| 1.4.x | ✅ security fixes |
| 1.3.x | ✅ security fixes |
| 1.2.x | ✅ security fixes |
| 1.0.x | ✅ security fixes |
| < 1.0 | ❌ |

OverloadCore v1.4.0 targets **Horizon Server 26.4.1** (pinned SDK). Security fixes are released for
the latest `1.4.x` line. The mod ships 20 modules (admin, ai_api, antibot, antigrief, auction, auth,
chat_filter, chat_translate, display, economy, essentials, locale, map, menus, perms, pregen, protect,
resourcepack, shop, updates).

## Reporting a vulnerability

Please **do not** open a public issue for security problems. Report them privately via GitHub
Security Advisories:

**https://github.com/djaleeecx/OverloadCore-/security/advisories/new**

Include:

- affected version/module (`auth`, `perms`, `economy`, `protect`, `map`, `map.web`, `ai_api`, MCP
  bridge, etc.);
- reproduction steps or proof of concept;
- impact assessment (privilege escalation, balance manipulation, secret/IP disclosure, DoS, …);
- suggested fix if you have one.

Never include real player passwords, password hashes, `ai_api` tokens, `chat_translate.api_key`
values or other live secrets in reports — rotate them first and use placeholders.

## Scope

In scope:

- OverloadCore native mod (`.hmod`), config templates and SQLite handling;
- authentication/permissions/economy/protection logic;
- `ai_api` HTTP server (`127.0.0.1:8787` by default) and MCP stdio bridge;
- embedded read-only web map (`map.web`, `127.0.0.1:8088` by default).

Out of scope:

- vulnerabilities in Horizon Server 26.4.1, Minecraft clients, the host OS or third-party mods;
- `test-server/` runner configs intended for local testing (`online_mode = false`, `bind = ""`);
- misconfiguration where the operator explicitly exposes `ai_api`/`map.web` or weak admin
  credentials (unless OverloadCore fails to enforce its own documented loopback/read-only/masking
  guarantees).

## Security guarantees to check

- `ai_api` refuses non-loopback `bind`; requests require bearer tokens with scopes; token values and
  `chat_translate.api_key` are masked as `***`.
- `map.web` is strictly read-only (`GET`/`HEAD`; other methods `405`), serves only `/`,
  `/api/meta`, `/api/overlays`, `/api/tiles`, and returns `404` for `/api/v1/*` (no `ai_api`,
  config, economy or log access).
- Passwords are stored only as Argon2id hashes; public SDK types do not expose passwords/hashes or
  player IP addresses (`PlayerSession::address` is internal).
- Economy mutations use integer cents and `BEGIN IMMEDIATE` transactions with `eco_transactions`
  audit rows.
