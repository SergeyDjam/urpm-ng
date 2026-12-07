# Changelog

Все заметные изменения проекта. Формат основан на
[Keep a Changelog](https://keepachangelog.com/ru/1.1.0/),
версии следуют [Semantic Versioning](https://semver.org/lang/ru/).

## [Unreleased]

## [0.1.0] - 2026-12-05

### Added

- Нативный CLI `urpm-ng` с командами `query`, `install`, `remove`, `media`,
  `file-search` и `auto-update`; выбор бэкендов `--rpmdb-backend` и
  `--tx-backend`.
- Разовое чтение `urpmi.cfg`, `skip.list`, `prefer.list`, `inst.list`,
  `proxy.cfg`, подстановки `$ARCH`/`$RELEASE`/`$HOST`.
- Разбор синтеза hdlist и запись Packdrakeng 1.14; общий безопасный парсер
  RPM-заголовков rpm3–rpm6/rpm5.
- EVR-сравнение по правилам `rpmvercmp` (включая `~` и `^`) и
  эвристический resolver: кандидаты, prefer, arch-compat, conflicts,
  obsoletes, каскадное удаление, диагностика неразрешимости.
- Инкрементальное обновление медиа по `MD5SUM`/`media_info`, HTTP(S)- и
  file-транспорты, retry/backoff, resume, checksum и атомарная запись.
- `db-rpmcli` (read-only fallback) и `db-bdb` — прямое чтение Berkeley DB
  5.2 (`/var/lib/rpm/Packages`) без `rpm` CLI.
- `tx-rpmcli` и `tx-librpm`: установка/удаление одной `rpmts`-транзакцией,
  erase по `RPMTAG_NVRA`, флаги `--justdb`, `--noscripts`, `--excludedocs`,
  `--replacepkgs`, `--replacefiles`, `--oldpackage`.
- `lock-flock`: `flock` на `{root}/var/lib/rpm/.RPMLOCK`,
  `--nolock`/`--wait-lock` с диагностикой PID владельца.
- Проверка подписей через `sig-rpmcli` (`rpm --checksig`).
- Golden-diff harness: 11/11 read-only кейсов и 2/2 транзакционных
  (`install --justdb nano`, `remove --justdb less`) против Perl-эталона.
- `run-transactions.sh --real`: установка payload в изолированный root,
  сравнение дерева файлов и round-trip install/remove; `urpm-ng remove`
  получил `--noscripts`; `GOLDEN_REAL_SCRIPTS=1` включает scriptlets.
- Полное удаление Perl runtime/FFI; guard `tools/check-no-perl.sh`.

### Changed

- Архитектура «порты и адаптеры»: доменные крейты без FFI, C-код только в
  плагинах (`db-bdb`, `tx-librpm`).
- Запись RPMDB выполняет librpm/rpm CLI; `db-bdb` остаётся read-only.
- `--tx-backend=auto` по умолчанию: librpm, если собран, иначе rpmcli;
  `tx-rpmcli` не повторяет проверку подписей/дайджестов (`--nosignature`,
  `--nodigest`) — их делает `sig-rpmcli`.
- Версия workspace и changelog ведутся в одном месте (`Cargo.toml` +
  `CHANGELOG.md`); добавлены `--version`, `tools/bump-version.sh`,
  `tools/check-version.sh` и `tools/release-notes.sh`.
- CI переведён на urpm-ng: fmt, build, test, clippy, проверка версии и
  changelog, запрет Perl; добавлен опциональный ROSA/rpm5 integration job.
- Release workflow по тегу `v*` собирает исходный архив и release notes из
  changelog.

### Fixed

- Приоритет `@info@`-fullname над коротким self-provide в synthesis.
- Семантика `--not-available` и нормализация `(none)` для arch/epoch.
- Сопоставление version-only зависимостей (`gzip = 1.15`).
- Учёт файловых зависимостей и scriptlet-зависимостей при каскадном
  удалении.

### Security

- `tools/check-no-perl.sh` запрещает возврат Perl runtime/FFI и вызовов
  `perl -e` в рабочем дереве.

### Known limitations

- Реальная установка с файловой системой и scriptlets (не `--justdb`) ещё
  не проверена на целевом стенде.
- `db-bdb` не пишет; запись идёт через `tx-librpm`/`tx-rpmcli`.
- Нативные режимы `query --src/--changelog/--sourcerpm/--env`,
  `--searchmedia`, `--sortmedia`, install source/buildrequires,
  `--no-install`, `--no-uninstall` пока завершаются явной ошибкой.
- Fuzz-корпус, покрытие ≥90%, перф-бюджеты и проверка детерминизма ещё
  не закрыты.
