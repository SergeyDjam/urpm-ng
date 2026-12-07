# urpm-ng

Нативная замена `urpmi`/`urpmq`/`urpmf` для ROSA 2016.1 и rpm 5.4.10.
Написан на Rust, без Perl runtime, с архитектурой «порты и адаптеры».

## Возможности

- `query`, `install`, `remove`, `media`, `file-search`, `auto-update`;
- чтение `urpmi.cfg`, `skip.list`, `prefer.list`, `inst.list`, подстановки
  `$ARCH`/`$RELEASE`/`$HOST`;
- разбор synthesis/hdlist и RPM-заголовков rpm3–rpm6/rpm5;
- эвристический resolver с prefer, conflicts, obsoletes и каскадным
  удалением;
- инкрементальное обновление медиа, HTTP(S)/file-транспорты, retry/resume;
- чтение RPMDB через `rpm` CLI или напрямую Berkeley DB (`db-bdb`);
- транзакции через `rpm` CLI или librpm (`tx-librpm`, одна `rpmts`-транзакция);
- блокировка urpmi-транзакций через `flock` на `.RPMLOCK`.

## Сборка

```sh
cargo fmt --all
cargo build --release --locked
cargo test --release --locked
cargo clippy --all-targets --locked -- -D warnings
```

Для полнофункциональной сборки нужны заголовки rpm 5.x
(`lib64rpm-devel` на ROSA) и Berkeley DB (`db5.2-devel`). Без них
`tx-librpm`/`db-bdb` собираются как заглушки, а CLI остаётся рабочим с
`--rpmdb-backend=rpmcli` и `--tx-backend=rpmcli`. По умолчанию
`--tx-backend=auto`: `librpm`, если он собран, иначе `rpmcli`.

## Запуск

```sh
target/release/urpm-ng --version
target/release/urpm-ng query --list
target/release/urpm-ng install --test nano
target/release/urpm-ng --tx-backend librpm install --test nano
```

Проверка совместимости с Perl-эталоном:

```sh
sudo tools/golden-diff/run-all.sh
sudo env GOLDEN_TX_BACKEND=librpm GOLDEN_REMOVE_PACKAGE=less \
  tools/golden-diff/run-transactions.sh
# реальная установка payload и round-trip install/remove:
sudo env GOLDEN_TX_BACKEND=librpm \
  tools/golden-diff/run-transactions.sh --real
```

## Версионирование

- Версия проекта — `version` в `[workspace.package]` корневого `Cargo.toml`;
  все крейты наследуют её через `version.workspace = true`.
- Формат — [Semantic Versioning](https://semver.org/lang/ru/).
- Изменения ведутся в [`CHANGELOG.md`](CHANGELOG.md) по Keep a Changelog:
  новые записи добавляются в `## [Unreleased]`.
- Релиз:

  ```sh
  tools/bump-version.sh 0.2.0
  git add Cargo.toml Cargo.lock CHANGELOG.md deploy/urpm-ng.spec
  git commit -m "release: 0.2.0"
  git tag v0.2.0
  git push origin main --tags
  ```

- `tools/check-version.sh` проверяет согласованность `Cargo.toml`,
  `CHANGELOG.md` и `deploy/urpm-ng.spec`; с аргументом `vX.Y.Z` — ещё и тег.
- `tools/release-notes.sh vX.Y.Z` печатает секцию changelog для релиза.

## CI

`.github/workflows/ci.yml` проверяет версию/changelog, запрет Perl,
форматирование, сборку, тесты и clippy. Интеграционный job для ROSA
включается переменной репозитория `ENABLE_ROSA_RUNNER=true` и запускается на
self-hosted runner с rpm5.

`.github/workflows/release.yml` по тегу `v*` проверяет версию, формирует
release notes из `CHANGELOG.md` и публикует исходный архив с контрольными
суммами.

## Лицензия

GPL-3.0. См. [`LICENSE`](LICENSE).
