# overload-mcp — тонкий MCP stdio-мост

Standalone Python-адаптер (только стандартная библиотека) к локальному Control Plane
`OverloadCore` (`ai_api`). Работает как MCP-сервер по `stdio` (JSON-RPC 2.0) и не требует
открывать порты наружу: HTTP API слушает только loopback (`127.0.0.1:8787`).

## Переменные окружения

- `OVERLOAD_API_URL` — адрес API (по умолчанию `http://127.0.0.1:8787`);
- `OVERLOAD_API_TOKEN` — bearer-токен из `[[ai_api.tokens]]` с нужными скоупами
  (`read`, `investigate`, `config`, `actions`).

## Инструменты MCP

| Инструмент | API | Скоуп |
| --- | --- | --- |
| `status` | `GET /api/v1/status` | `read` |
| `player_info` (`player`) | `GET /api/v1/players/<name>` | `read` |
| `get_config` | `GET /api/v1/config` | `read` |
| `update_config` (`changes`) | `PATCH /api/v1/config` | `config` |
| `lookup_protect` (`u`, `since`, `r`, `x`, `y`, `z`, `dim`, `limit`) | `GET /api/v1/logs/protect` | `investigate` |
| `lookup_economy` (`u`, `since`, `limit`) | `GET /api/v1/logs/economy` | `investigate` |
| `investigate_player` (`player`, `since`, `limit`) | `GET /api/v1/investigate` | `investigate` |
| `call_tool` (`tool`, `arguments`) | `POST /api/v1/tools/<tool>` | `actions` |

## Пример для OpenCode (`opencode.json` / `opencode.jsonc`)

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

## Пример для Cursor (`.cursor/mcp.json`)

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

## Подключение через SSH без открытия портов

Запустите мост на сервере через SSH, передав токен в окружении; MCP-клиент общается с
локальным stdin/stdout процесса `ssh`:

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

Порт `8787` остаётся привязанным только к `127.0.0.1` на сервере; наружу публикуется
исключительно SSH.

## Проверка вручную

```powershell
$env:OVERLOAD_API_URL = "http://127.0.0.1:8787"
$env:OVERLOAD_API_TOKEN = "readonly-token"
'{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}' |
    python tools/overload-mcp/overload_mcp.py
```

Или одной командой по строкам:

```powershell
@(
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}',
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}',
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"status","arguments":{}}}'
) | python tools/overload-mcp/overload_mcp.py
```
