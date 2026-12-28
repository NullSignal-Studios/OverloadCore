# OverloadCore v1.0.1 (Русский)

Русская версия документации. English: [README.md](README.md).

Модульный серверный мод для **Horizon Server 26.4.1** (Minecraft Java 26.4.1): авторизация, права, экономика,
эссенциалы, защита, отображение, меню, магазин, аукцион, 2D-карта и веб-карта, чат-инструменты,
локальный Control Plane.

## Новое в v1.0.1

- Двуязычная локализация (EN по умолчанию + RU): `locale = "en"` в конфиге, персональный `/locale`,
  каталоги `locales/en.toml` и `locales/ru.toml`, fallback-цепочка `player_lang -> config.locale -> "en" -> key`.
- Проверка обновлений (`[updates]`): асинхронный GitHub Releases, уведомление консоли и админов при входе,
  `update_available` в `/api/v1/status`.
- Безопасное обновление одной командой: `/overload update check` и `/overload update` (скачивание + проверка
  SHA-256, бэкап, staging `.pending`, helper-скрипт, защита от даунгрейда).

Документация: `docs/CONFIG_GUIDE.md`, `docs/COMMANDS_AND_PERMS.md`, `docs/API_SDK.md`.