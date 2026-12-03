# What is this?

**Задавайте вопросы о своих файлах — прямо из Проводника, терминала или MCP-клиента.**

[English](README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md)

[![CI](https://github.com/LevapVeeskela/lv24-what-is-this/actions/workflows/ci.yml/badge.svg)](https://github.com/LevapVeeskela/lv24-what-is-this/actions/workflows/ci.yml)
[![Releases](https://img.shields.io/github/v/release/LevapVeeskela/lv24-what-is-this)](https://github.com/LevapVeeskela/lv24-what-is-this/releases)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE-APACHE)

What is this? превращает выбранные локальные файлы и папки в ограниченный, проверяемый контекст для языковой модели. Используйте свой облачный API или локальный рантайм; обязательного аккаунта, подписки или собственного модельного сервиса нет.

> Этот README описывает текущий исходный код. Опубликованный релиз может отставать от него: перед использованием новых параметров и возможностей UI в установленной версии сверяйтесь с [описанием релизов](https://github.com/LevapVeeskela/lv24-what-is-this/releases).

![Рабочее пространство в светлой теме с выбранными файлами и быстрыми запросами](docs/screenshots/welcome-ru.png)

## Возможности

| Интерфейс | Функции |
|---|---|
| Windows Desktop | Запуск из Проводника, drag-and-drop, просмотр и редактирование контекста, выбор провайдера и модели, потоковый Markdown-чат, отмена, повтор и регенерация, светлая/тёмная/системная темы |
| CLI | Разовые запросы, интерактивный чат, JSON или версионированный NDJSON, офлайн-просмотр контекста, автодополнение команд, настройка и диагностика |
| MCP | Четыре инструмента через stdio, структурированные результаты ask/preview, уведомления о прогрессе и отмена |
| Core | Параллельная классификация файлов, ограниченный контекст, проверяемый лексический индекс, опциональные локальные embeddings, проекция и компрессия истории, повтор запросов списка моделей |
| Local inference | Обнаружение Ollama, LM Studio, vLLM и llama.cpp; явно включаемые семантическое ранжирование и серверная токенизация |

## Скриншоты

Скриншоты настоящего Tauri/WebView2 с синтетическими локальными файлами и детерминированным демонстрационным провайдером. Ответ на скриншоте — тестовый пример, а не оценка качества модели.

| Чат в тёмной теме | Skeleton загрузки |
|---|---|
| ![Чат в тёмной теме](docs/screenshots/chat-dark.png) | ![Скелетон ожидания первого токена](docs/screenshots/loading-dark.png) |

![Настройки провайдеров и обнаружение локальных серверов](docs/screenshots/settings-light.png)

Обновлённый интерфейс содержит быстрые запросы (заполняют поле ввода без отправки), доступные индикаторы загрузки, карточки контекста, читаемые Markdown-таблицы и код, поддержку reduced motion. Английский, русский и упрощённый китайский поддерживают одинаковые функции.

## Установка

Скачайте архив из [GitHub Releases](https://github.com/LevapVeeskela/lv24-what-is-this/releases). Распакуйте в доверенную папку; не разделяйте файлы GUI-комплекта. При необходимости добавьте папку CLI в PATH.

| Платформа | Артефакт |
|---|---|
| Windows x86_64 Desktop + CLI + MCP | `what-is-this-windows-x86_64-gui.zip` |
| Windows x86_64 без GUI | `what-is-this-windows-x86_64.zip` |
| Linux x86_64 без GUI | `what-is-this-linux-x86_64.zip` |

Для Desktop нужен WebView2. Опубликованные Windows-бинарники и установщики не имеют Authenticode-подписи; подписанный манифест релиза — отдельный механизм. Возможны предупреждения SmartScreen. Нативные Desktop-интеграции macOS/Linux и ARM64-пакеты пока не публикуются.

```sh
what-is-this --version
what-is-this config validate
```

## Быстрый старт

**Desktop:** запустите `WhatIsThis.exe`, пройдите мастер настройки, выберите провайдера и модель. Перетащите файлы/папки в окно или откройте выборку через меню Проводника. В разделе **Показать файлы** проверьте включение, усечение и причины исключения до отправки.

**Локальная модель:** запустите рантайм и убедитесь, что нужная модель доступна. Пример с Ollama:

```sh
what-is-this providers discover
what-is-this setup --preset ollama --provider ollama --model qwen3:8b --skip-verify
what-is-this doctor --network
what-is-this ask -q "Что делает этот проект?" .
what-is-this chat --provider ollama .
```

В интерактивном чате одна строка — один вопрос; `:reset` очищает историю, `:quit` завершает сеанс. История ограничена и не сохраняется на диск.

**Облачная модель:** запустите `what-is-this setup` или предварительно задайте переменную окружения для `--key-env`. Пример:

```sh
what-is-this setup --preset openai --provider openai --model gpt-4o --key-env OPENAI_API_KEY --skip-verify
```

Укажите идентификатор доступной вам модели. Мастер или `providers models <id> --refresh` проверит список.

## Провайдеры

Три типа адаптеров: `openai_compat`, `anthropic` и `gemini`. Встроенные пресеты:

| Пресет | Адрес по умолчанию | Ссылка на ключ |
|---|---|---|
| ollama | http://127.0.0.1:11434/v1 | none |
| lm-studio | http://127.0.0.1:1234/v1 | none |
| vllm | http://127.0.0.1:8000/v1 | none |
| llama-cpp | http://127.0.0.1:8080/v1 | none |
| openai | https://api.openai.com/v1 | OPENAI_API_KEY |
| anthropic | https://api.anthropic.com/v1 | ANTHROPIC_API_KEY |
| gemini | https://generativelanguage.googleapis.com/v1beta | GEMINI_API_KEY |
| openrouter | https://openrouter.ai/api/v1 | OPENROUTER_API_KEY |
| groq | https://api.groq.com/openai/v1 | GROQ_API_KEY |
| mistral | https://api.mistral.ai/v1 | MISTRAL_API_KEY |
| deepseek | https://api.deepseek.com/v1 | DEEPSEEK_API_KEY |
| xai | https://api.x.ai/v1 | XAI_API_KEY |
| together | https://api.together.xyz/v1 | TOGETHER_API_KEY |
| fireworks | https://api.fireworks.ai/inference/v1 | FIREWORKS_API_KEY |
| custom | указать --base-url | keyring / env / none |

Пресеты — настройки по умолчанию, а не встроенные модели или бесплатный доступ к API. Обнаружение локальных серверов проверяет четыре стандартных loopback-адреса без ключей; успешный список моделей сам по себе не гарантирует генерацию.

## Контекст и расширенный CLI

```sh
what-is-this context preview --provider ollama .
what-is-this context preview --provider ollama --content-relevant -q "authentication" .
what-is-this ask --relevant -q "Где обрабатываются ошибки?" src/
what-is-this ask --content-relevant -q "Где проверяются учетные данные?" src/
what-is-this ask --json -q "Обобщи содержимое" .
what-is-this ask --ndjson -q "Обобщи содержимое" .
what-is-this completions powershell
```

Preview работает офлайн. JSON содержит ответ, модель, необязательный usage и учёт файлов; NDJSON выдаёт события start/delta/done. Сводка контекста содержит размеры и статусы, а не содержимое файлов. Обычный режим потоково печатает ответ в stdout, диагностику — в stderr.

**Локальный семантический поиск (опционально):** настройте отдельный keyless/headerless OpenAI-compatible embedding-провайдер на буквальном loopback `/v1`. Нужна специализированная embedding-модель, например BGE-M3, а не произвольная чат-модель.

```sh
what-is-this ask --embedding-provider local-embedding -q "Где проверяются учетные данные?" src/
what-is-this ask --provider llama-cpp --local-tokenizer -q "Объясни код" src/
what-is-this chat --provider llama-cpp --local-tokenizer --compact-history src/
```

Семантический режим переранжирует до 32 непрямо выбранных лексических кандидатов по ограниченным UTF-8-выдержкам, cosine similarity и взвешенному reciprocal rank fusion. Требует фильтрации секретов и запрета следования по symlink; скрытого облачного fallback нет. Embedding-сервер получает вопрос и выдержки: доверяйте этому серверу. Серверная токенизация требует одной совпадающей модели, известного окна и llama.cpp-совместимых template/tokenize API. Первичная сборка контекста использует оценку. Компрессия истории сохраняет помеченные дословные выдержки, не генерирует саммари через модель.

## MCP-интеграция

Claude Code / Claude Desktop и другие клиенты с `mcpServers`:

```json
{
  "mcpServers": {
    "what-is-this": {
      "command": "C:\\path\\to\\what-is-this.exe",
      "args": ["mcp"]
    }
  }
}
```

OpenCode:

```json
{"mcp":{"what-is-this":{"type":"local","command":["C:\\path\\to\\what-is-this.exe","mcp"]}}}
```

Codex:

```toml
[mcp_servers.what-is-this]
command = "C:\\path\\to\\what-is-this.exe"
args = ["mcp"]
```

Укажите реальный путь к бинарнику (прямые слэши на Linux/macOS). Доступен также отдельный `what-is-this-mcp`. См. [схемы MCP](docs/mcp.md).

| Инструмент | Назначение |
|---|---|
| wit_ask | Ответ по выбранным путям; опционально ранжирование, embedding-провайдер и токенизатор |
| wit_context_preview | Просмотр контекста без обращения к модели |
| wit_list_providers | Список настроенных провайдеров без значений ключей |
| wit_list_models | Запрос и кэширование списка моделей провайдера |

Пример аргументов `wit_ask`:

```json
{"paths":["src","Cargo.toml"],"question":"Объясни архитектуру","provider":"ollama","content_relevant":true}
```

В stdio stdout содержит только JSON-RPC, диагностика идёт в stderr. Относительные пути разрешаются на машине MCP-сервера, а не на файловой системе удалённого клиента.

## Настройки, приватность и безопасность

- Приоритет конфигурации: `--config <FILE>` → `WIT_CONFIG_DIR/config.toml` → системная папка (Windows: `%APPDATA%\LV24\WhatIsThis\config.toml`).
- `.what-is-this.toml` может ужесточать бюджеты и менять разрешённые поля существующих провайдеров, но не адреса/авторизацию и не ослаблять ограничения секретов/symlink.
- Храните ключи в системном keychain или ссылайтесь на `env:NAME`; для loopback без ключа — `none`. Не сохраняйте значения ключей в конфиге и заголовках, попадающих в Git.
- Содержимое выбранных файлов передаётся настроенному провайдеру. По умолчанию исключаются пути, похожие на секреты, учитываются ignore-правила и лимиты контекста. Это не гарантия обнаружения всех секретов. Проверяйте preview и выбирайте только доверенные провайдеру данные.
- Нет телеметрии, обязательного аккаунта и постоянной истории. Вызовы провайдера, обнаружение серверов, проверка setup, обновление списка моделей и подписанных релизов могут обращаться к сети.
- Междоменные редиректы запрещены; локальные embedding/tokenizer режимы запрещают прокси и редиректы. HTTP вне loopback запрещён без явного разрешения. Защита no-follow различается по ОС; абсолютная защита от всех гонок не гарантируется.

```sh
what-is-this config path
what-is-this config show
what-is-this config get context.max_files
what-is-this config set context.max_files 500
what-is-this config validate
what-is-this providers list
what-is-this providers models ollama --refresh
what-is-this providers test ollama --chat
what-is-this doctor
```

## Проводник Windows и обновления

```powershell
what-is-this open src/main.rs
what-is-this open --provider ollama src
what-is-this open --settings
what-is-this menu status
what-is-this menu install --dev --external-dir target\release
what-is-this menu uninstall
```

Пользовательское registry fallback-меню не требует повышения прав. Верхнеуровневое sparse MSIX-меню Windows 11 включается отдельно (Developer Mode для разработки или подписанный пакет). См. [Windows menu](docs/windows-menu.md). GUI-архив не является NSIS-установщиком.

```sh
what-is-this update --check
what-is-this update --yes
what-is-this update --rollback
what-is-this update --channel beta
```

Updater проверяет подпись манифеста и SHA-256 артефакта до подготовки обновления. Баннер Desktop устанавливает обновление и перезапускает приложение с помощью отдельного helper; предыдущие бинарники позволяют откатиться. CLI-обновление может завершиться ошибкой при занятых файлах, поэтому для GUI используйте встроенный updater. `WIT_NO_UPDATE=1` или `[update] check = false` отключают автоматические проверки; явная команда update остаётся доступной. Authenticode и публикация/перерегистрация подписанного MSIX — отдельные незакрытые задачи.

## Сборка и тестирование

Rust 1.95 (зафиксирован), Node.js, pnpm 9.15.0; для Windows Desktop нужны также инструменты Tauri/Windows SDK и WebView2.

```sh
cargo build --release -p wit-cli -p wit-mcp
cargo install --path crates/wit-cli
pnpm install --frozen-lockfile
pnpm --filter what-is-this-desktop build
```

Windows Desktop bundle из исходников:

```powershell
cargo build --release -p wit-cli -p wit-mcp -p wit-menu -p wit-update
pnpm --filter what-is-this-desktop tauri build
```

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check
pnpm --filter what-is-this-desktop lint
pnpm --filter what-is-this-desktop typecheck
pnpm --filter what-is-this-desktop test
```

Для headless Linux исключите Desktop crate из Clippy/tests workspace, если системных зависимостей Tauri нет. [Отчёт о проверках](docs/wave5-validation.md) содержит результаты реальных smoke-тестов llama.cpp/Qwen и BGE-M3, нативного E2E WebView2 и целевых мутаций. Скриншоты воспроизводятся на Windows с debug-бинарником Desktop командой `node scripts/capture_desktop_docs.mjs` (предварительно закройте другие экземпляры приложения).

## Документация

- [CLI](docs/cli.md) — команды, параметры, коды завершения
- [MCP](docs/mcp.md) — схемы и интеграции
- [Desktop](docs/desktop.md) — UI, настройка, приватность и обновления
- [Windows menu](docs/windows-menu.md) — интеграция и диагностика
- [Architecture](docs/architecture.md) — Rust crates и поток данных
- [Release signing](docs/release-signing.md) — безопасность обновлений
- [Validation](docs/wave5-validation.md) — результаты и ограничения

## Лицензия

[Apache-2.0](LICENSE-APACHE).
