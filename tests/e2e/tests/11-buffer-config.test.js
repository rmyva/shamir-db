/**
 * Per-table buffer config DDL — get / set / alter.
 *
 * Wire format (admin/types.rs):
 *   {get_buffer_config:'<table>', repo?:'<repo>'}
 *     → records:[{ table, repo, config: {...} | null }]
 *
 *   {set_buffer_config:'<table>', repo?:'<repo>',
 *    config:{max_bytes, max_entries, ttl_ms?, flush_interval_ms,
 *            flush_batch_size}}
 *     → records:[{ set_buffer_config, repo, config }]
 *
 *   {alter_buffer_config:'<table>', repo?:'<repo>', patch:{...}}
 *     → records:[{ alter_buffer_config, repo, config }]
 *
 * Patch three-state contract for ttl_ms:
 *   - omit key             → keep current
 *   - explicit `null`      → clear TTL
 *   - numeric value (ms)   → set TTL
 *
 * The other knobs (max_bytes, max_entries, flush_interval_ms,
 * flush_batch_size) are plain optional.
 *
 * A disk repository has a buffer, an `in_memory` one has none. No write is
 * delayed, so the two write-back knobs keep their defaults (500 ms, 256).
 */

'use strict';

const { ddl } = require('@shamir/client');

module.exports = async function ({
  client,
  fixtures,
  test,
  assert,
  assertEq,
  assertThrows,
}) {
  function fullCfg(overrides = {}) {
    return Object.assign(
      {
        max_bytes: 1048576,
        max_entries: 500,
        ttl_ms: 7000,
        flush_interval_ms: 500,
        flush_batch_size: 256,
      },
      overrides
    );
  }

  test('get_buffer_config returns null when never set', async () => {
    const dbName = await fixtures.setupDb(client, 'bcfg_unset', ['t']);
    const resp = await client.execute(dbName, {
      id: 'get-unset',
      queries: { g: ddl.getBufferConfig('t', { repo: 'main' }) },
    });
    const row = resp.results.g.records[0];
    assertEq(row.table, 't');
    assertEq(row.repo, 'main');
    assert(
      row.config === null,
      `expected null config, got ${JSON.stringify(row.config)}`
    );
  });

  test('an in_memory repository refuses a buffer config', async () => {
    const dbName = fixtures.uniqueDbName('bcfg_nobuf');
    await client.execute('default', {
      id: 'mk-db',
      queries: { mk: ddl.createDb(dbName) },
    });
    await client.execute(dbName, {
      id: 'mk-repo',
      queries: {
        mr: ddl.createRepo('main', { engine: 'in_memory' }),
        t: ddl.createTable('t', { repo: 'main' }),
      },
    });
    await assertThrows(
      () =>
        client.execute(dbName, {
          id: 'set',
          queries: { s: ddl.setBufferConfig('t', fullCfg(), { repo: 'main' }) },
        }),
      (e) => e.code === 'buffer_config_no_effect'
    );
  });

  test('a repository made by CREATE REPO takes a buffer config', async () => {
    const dbName = await fixtures.setupDb(client, 'bcfg_made', ['t']);
    await client.execute(dbName, {
      id: 'set',
      queries: { s: ddl.setBufferConfig('t', fullCfg(), { repo: 'main' }) },
    });
    const resp = await client.execute(dbName, {
      id: 'get',
      queries: { g: ddl.getBufferConfig('t', { repo: 'main' }) },
    });
    assertEq(resp.results.g.records[0].config.max_entries, 500);
  });

  test('set_buffer_config then get_buffer_config roundtrip', async () => {
    const [t] = await fixtures.setupBufferedTables(client, ['bcfg_set']);

    const setResp = await client.execute('default', {
      id: 'set',
      queries: {
        s: ddl.setBufferConfig(t, fullCfg(), { repo: 'main' }),
      },
    });
    const setRow = setResp.results.s.records[0];
    assertEq(setRow.set_buffer_config, t);
    assertEq(setRow.config.max_bytes, 1048576);
    assertEq(setRow.config.ttl_ms, 7000);
    assertEq(setRow.config.flush_interval_ms, 500);

    const getResp = await client.execute('default', {
      id: 'get',
      queries: { g: ddl.getBufferConfig(t, { repo: 'main' }) },
    });
    const cfg = getResp.results.g.records[0].config;
    assert(cfg !== null, 'config must be present after set');
    assertEq(cfg.max_bytes, 1048576);
    assertEq(cfg.max_entries, 500);
    assertEq(cfg.ttl_ms, 7000);
    assertEq(cfg.flush_interval_ms, 500);
    assertEq(cfg.flush_batch_size, 256);
  });

  test('alter_buffer_config partial update keeps untouched knobs', async () => {
    const [t] = await fixtures.setupBufferedTables(client, ['bcfg_alter']);

    // Seed with a known full config.
    await client.execute('default', {
      id: 'seed',
      queries: {
        s: ddl.setBufferConfig(t, fullCfg(), { repo: 'main' }),
      },
    });

    // Bump just two knobs.
    const alterResp = await client.execute('default', {
      id: 'alter',
      queries: {
        a: ddl.alterBufferConfig(
          t,
          { max_bytes: 2097152, max_entries: 9999 },
          { repo: 'main' }
        ),
      },
    });
    const altered = alterResp.results.a.records[0].config;
    assertEq(altered.max_bytes, 2097152);
    assertEq(altered.max_entries, 9999);
    // Untouched knobs survive.
    assertEq(altered.flush_interval_ms, 500);
    assertEq(altered.flush_batch_size, 256);
    // ttl_ms NOT in patch — must keep seeded value (three-state).
    assertEq(altered.ttl_ms, 7000);

    const getResp = await client.execute('default', {
      id: 'after',
      queries: { g: ddl.getBufferConfig(t, { repo: 'main' }) },
    });
    const cfg = getResp.results.g.records[0].config;
    assertEq(cfg.max_bytes, 2097152);
    assertEq(cfg.max_entries, 9999);
    assertEq(cfg.ttl_ms, 7000);
  });

  test('alter_buffer_config with ttl_ms:null clears TTL', async () => {
    const [t] = await fixtures.setupBufferedTables(client, ['bcfg_ttlnull']);

    await client.execute('default', {
      id: 'seed',
      queries: {
        s: ddl.setBufferConfig(t, fullCfg(), { repo: 'main' }),
      },
    });

    const alterResp = await client.execute('default', {
      id: 'alter',
      queries: {
        a: ddl.alterBufferConfig(t, { ttl_ms: null }, { repo: 'main' }),
      },
    });
    const cfg = alterResp.results.a.records[0].config;
    assert(
      cfg.ttl_ms === null || cfg.ttl_ms === undefined,
      `expected null/undefined ttl_ms, got ${JSON.stringify(cfg.ttl_ms)}`
    );
    // Everything else unchanged.
    assertEq(cfg.max_bytes, 1048576);
    assertEq(cfg.flush_interval_ms, 500);
  });

  test('alter from no prior config falls back to engine defaults', async () => {
    const [t] = await fixtures.setupBufferedTables(client, ['bcfg_fresh']);

    const alterResp = await client.execute('default', {
      id: 'alter',
      queries: {
        a: ddl.alterBufferConfig(t, { max_entries: 42 }, { repo: 'main' }),
      },
    });
    const cfg = alterResp.results.a.records[0].config;
    assertEq(cfg.max_entries, 42);
    // Engine defaults from MemBufferConfig::default.
    assertEq(cfg.flush_interval_ms, 500);
    assertEq(cfg.flush_batch_size, 256);
  });

  test('set_buffer_config persists across batches', async () => {
    const [t] = await fixtures.setupBufferedTables(client, ['bcfg_persist']);

    await client.execute('default', {
      id: 'set',
      queries: {
        s: ddl.setBufferConfig(t, fullCfg(), { repo: 'main' }),
      },
    });

    // Brand-new batch, brand-new request id — has to land the same
    // value because it was written into info_store.
    const resp = await client.execute('default', {
      id: 'get-later',
      queries: { g: ddl.getBufferConfig(t, { repo: 'main' }) },
    });
    const cfg = resp.results.g.records[0].config;
    assertEq(cfg.max_bytes, 1048576);
    assertEq(cfg.ttl_ms, 7000);
  });

  test('per-table configs are independent', async () => {
    const [a, b] = await fixtures.setupBufferedTables(client, [
      'bcfg_indep_a',
      'bcfg_indep_b',
    ]);

    await client.execute('default', {
      id: 'set-a',
      queries: {
        s: ddl.setBufferConfig(a, fullCfg({ max_entries: 111 }), {
          repo: 'main',
        }),
      },
    });

    const aResp = await client.execute('default', {
      id: 'get-a',
      queries: { g: ddl.getBufferConfig(a, { repo: 'main' }) },
    });
    const bResp = await client.execute('default', {
      id: 'get-b',
      queries: { g: ddl.getBufferConfig(b, { repo: 'main' }) },
    });

    assertEq(aResp.results.g.records[0].config.max_entries, 111);
    assert(
      bResp.results.g.records[0].config === null,
      `table b must have null config: ${JSON.stringify(bResp.results.g.records[0].config)}`
    );
  });

  test('repo defaults to main when omitted', async () => {
    const [t] = await fixtures.setupBufferedTables(client, ['bcfg_dfltrepo']);

    // No `repo` opt — should target `main` per default_repo().
    const setResp = await client.execute('default', {
      id: 'set',
      queries: {
        s: ddl.setBufferConfig(t, fullCfg({ max_bytes: 222 })),
      },
    });
    assertEq(setResp.results.s.records[0].config.max_bytes, 222);
    assertEq(setResp.results.s.records[0].repo, 'main');

    const getResp = await client.execute('default', {
      id: 'get',
      queries: { g: ddl.getBufferConfig(t) },
    });
    assertEq(getResp.results.g.records[0].config.max_bytes, 222);
    assertEq(getResp.results.g.records[0].repo, 'main');
  });
};
