# overload-mcp — MCP stdio bridge

Standalone Python utility (stdlib only, no external dependencies) bridging the OverloadCore
Control Plane (`ai_api`) to an MCP client over stdio (JSON-RPC 2.0). The HTTP API is reached on
loopback (`127.0.0.1:8787`).

## Environment variables

- `OVERLOAD_API_URL` — API base URL (default `http://127.0.0.1:8787`);
- `OVERLOAD_API_TOKEN` — bearer token from `[[ai_api.tokens]]` with the required scopes
  (`read`, `investigate`, `config`, `actions`).

## MCP tools

| Tool | API | Scope |
| --- | --- | --- |
| `status` | `GET /api/v1/status` | `read` |
| `player_info` (`player`) | `GET /api/v1/players/<name>` | `read` |
| `get_config` | `GET /api/v1/config` | `read` |
| `update_config` (`changes`) | `PATCH /api/v1/config` | `config` |
| `lookup_protect` (`u`, `since`, `r`, `x`, `y`, `z`, `dim`, `limit`) | `GET /api/v1/logs/protect` | `investigate` |
| `lookup_economy` (`u`, `since`, `limit`) | `GET /api/v1/logs/economy` | `investigate` |
| `investigate_player` (`player`, `since`, `limit`) | `GET /api/v1/investigate` | `investigate` |
| `call_tool` (`tool`, `arguments`) | `POST /api/v1/tools/<tool>` | `actions` |

## OpenCode (`opencode.json` / `opencode.jsonc`)

```json
{
  "mcp": {
    "overload": {
      "type": "local",
      "command": ["python", "/opt/OverloadCore/tools/overload-mcp/overload_mcp.py"],
      "environment": {
        "OVERLOAD_API_URL": "http://127.0.0.1:8787",
        "OVERLOAD_API_TOKEN": "replace-with-your-token"
      },
      "enabled": true
    }
  }
}
```

## Cursor (`.cursor/mcp.json`)

```json
{
  "mcpServers": {
    "overload": {
      "command": "python",
      "args": ["/opt/OverloadCore/tools/overload-mcp/overload_mcp.py"],
      "env": {
        "OVERLOAD_API_URL": "http://127.0.0.1:8787",
        "OVERLOAD_API_TOKEN": "replace-with-your-token"
      }
    }
  }
}
```

## Remote (via SSH)

If the server is reachable only over SSH, run the bridge remotely:

```json
{
  "mcpServers": {
    "overload-remote": {
      "command": "ssh",
      "args": [
        "user@your-server",
        "OVERLOAD_API_TOKEN='replace-with-your-token' python3 /opt/OverloadCore/tools/overload-mcp/overload_mcp.py"
      ]
    }
  }
}
```

Port `8787` stays on `127.0.0.1` on the server; only the stdio channel crosses SSH.

## Quick test

```powershell
$env:OVERLOAD_API_URL = "http://127.0.0.1:8787"
$env:OVERLOAD_API_TOKEN = "readonly-token"
'{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}' |
    python tools/overload-mcp/overload_mcp.py
```

Then a multi-request smoke test:

```powershell
@(
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}',
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}',
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"status","arguments":{}}}'
) | python tools/overload-mcp/overload_mcp.py
```