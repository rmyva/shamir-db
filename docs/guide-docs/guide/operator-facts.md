# Факты для оператора

## Порядок строк без `ORDER BY`

`ORDER BY` — единственная документированная гарантия явного порядка; если порядок важен, указывайте его. Порядок строк с равными значениями сортировки описан в [01-queries.md](./01-queries.md#order-by--limit).

Для обычного потокового скана `Latest` наблюдаемая реализация такова: сырой поток `Table::list_stream` следует байтовому порядку ключей итератора бэкенда — Fjall продолжает после `Bound::Excluded(last_key)` (`crates/storage/shamir-storage/src/stores/storage_fjall/store.rs:376-425`), а хранилище в памяти использует диапазон `TreeIndex` (`crates/storage/shamir-storage/src/stores/storage_in_memory.rs:236-260`). Поток MVCC в `TableManager::list_stream` использует `current_stream` (`crates/engine/shamir-engine-table/src/table_manager/accessors/table_manager_streaming.rs:143-175`): сначала выдаёт history, затем строки, существующие только в overlay (`crates/storage/shamir-tx/src/mvcc_store/history/mvcc_history.rs:717-810`; `version_entry.rs:293-318`). Поэтому объединённый вывод MVCC глобально не отсортирован по ключу; порядок внутри остатка overlay не заявляется.

Тест `test_limit_pushdown_no_order_by_matches_full_projection` (`crates/engine/shamir-engine/src/table/tests/index_lifecycle/base_index/index_scan_tests.rs:619`, fixture at line 76) proves only that `LIMIT` preserves the full result's order. Its fixture creates `status_idx` and filters on `status`, so it does not prove unindexed scan order.


Архив для целевой платформы `x86_64-unknown-linux-gnu` собирается в задании на runner `ubuntu-latest` (`.github/workflows/release.yml:427–460`). Образы `rust:1.95-bookworm` и `debian:bookworm-slim` используются в отдельном задании сборки Docker-образа и проверки его запуска (`release.yml:544–568`), а не при сборке архива. Эти сведения не устанавливают минимальную glibc ABI или минимальную поддерживаемую версию Linux.

Минимальные версии glibc и ОС для исполняемого файла Linux из архива не заявляются: runner сборки не доказывает совместимость с более ранней системой. Минимальную runtime-платформу можно заявить только после ABI-инспекции и проверки запуска на выбранной базовой системе.

