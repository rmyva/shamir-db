import { describe, it, expect } from 'vitest';
import { ddl } from '../index.js';

describe('ddl.createFunction — lang/optimize', () => {
  it('omits lang and optimize when unset', () => {
    const op = ddl.createFunction('f', { wasm: 'AAEC' });
    expect(op).toEqual({
      create_function: 'f',
      replace: false,
      wasm: 'AAEC',
    });
    expect(op).not.toHaveProperty('lang');
    expect(op).not.toHaveProperty('optimize');
  });

  it.each(['shamir'] as const)('threads lang %s for source', (lang) => {
    const op = ddl.createFunction('f', { source: 'src', lang });
    expect(op).toEqual({
      create_function: 'f',
      replace: false,
      source: 'src',
      lang,
    });
    expect(op).not.toHaveProperty('optimize');
  });

  it.each(['auto', 'now', 'never'] as const)('threads optimize %s', (optimize) => {
    const op = ddl.createFunction('f', { wasm: 'AAEC', optimize });
    expect(op).toEqual({
      create_function: 'f',
      replace: false,
      wasm: 'AAEC',
      optimize,
    });
    expect(op).not.toHaveProperty('lang');
  });
});

describe('ddl.describeFunction / exportFunction', () => {
  it('describeFunction wire shape', () => {
    expect(ddl.describeFunction('f')).toEqual({
      describe_function: 'f',
    });
  });

  it('exportFunction wire shape', () => {
    expect(ddl.exportFunction('f')).toEqual({
      export_function: 'f',
    });
  });
});

describe('ddl.checkFunction', () => {
  it('wasm only', () => {
    expect(ddl.checkFunction({ wasm: 'AAEC' })).toEqual({
      check_function: {
        wasm: 'AAEC',
      },
    });
  });

  it('source only — lang required', () => {
    expect(ddl.checkFunction({ source: 'src', lang: 'shamir' })).toEqual({
      check_function: {
        lang: 'shamir',
        source: 'src',
      },
    });
  });

  it('wasm with explicit lang wasm', () => {
    expect(ddl.checkFunction({ wasm: 'AAEC', lang: 'wasm' })).toEqual({
      check_function: {
        lang: 'wasm',
        wasm: 'AAEC',
      },
    });
  });

  it('with lang and optimize', () => {
    expect(
      ddl.checkFunction({ source: 'src', lang: 'shamir', optimize: 'now' }),
    ).toEqual({
      check_function: {
        lang: 'shamir',
        source: 'src',
        optimize: 'now',
      },
    });
  });

  it('omits unset fields', () => {
    const op = ddl.checkFunction({ wasm: 'AAEC' });
    expect(op.check_function).not.toHaveProperty('lang');
    expect(op.check_function).not.toHaveProperty('source');
    expect(op.check_function).not.toHaveProperty('optimize');
  });

  it('throws TypeError when neither wasm nor source', () => {
    expect(() => ddl.checkFunction({})).toThrow(TypeError);
    expect(() => ddl.checkFunction({ lang: 'wasm' })).toThrow(TypeError);
  });

  it('throws TypeError when both wasm and source', () => {
    expect(() => ddl.checkFunction({ wasm: 'AAEC', source: 'src' })).toThrow(
      TypeError,
    );
  });

  it('throws TypeError when source has no lang or lang rust', () => {
    expect(() =>
      ddl.checkFunction({ source: 'src' } as never),
    ).toThrow(/lang is required when source is set.*'shamir'/);
    expect(() =>
      ddl.checkFunction({ source: 'src', lang: 'rust' }),
    ).toThrow(/lang 'rust' is not accepted for source.*cargo build --target wasm32-unknown-unknown/);
    expect(() =>
      ddl.checkFunction({ source: 'src', lang: 'wasm' }),
    ).toThrow(/'shamir'/);
  });

  it('throws TypeError when wasm has lang rust or shamir', () => {
    expect(() =>
      ddl.checkFunction({ wasm: 'AAEC', lang: 'rust' }),
    ).toThrow(/lang 'rust' is not accepted for wasm.*cargo build --target wasm32-unknown-unknown/);
    expect(() =>
      ddl.checkFunction({ wasm: 'AAEC', lang: 'shamir' }),
    ).toThrow(/'wasm'/);
  });
});

/**
 * Builder-level lang requirement (lane 2657): `source` requires explicit
 * `lang: 'shamir'`; `lang: 'rust'` is refused with wasm-build guidance.
 * Raw-op canonical fixtures are unchanged (canonical defaults intact).
 */
describe('builder-level lang requirement (source ⇒ shamir)', () => {
  it('createFunction requires lang shamir for source', () => {
    expect(() =>
      ddl.createFunction('f', { source: 'src' } as never),
    ).toThrow(TypeError);
    expect(() =>
      ddl.createFunction('f', { source: 'src' } as never),
    ).toThrow(/lang is required when source is set.*'shamir'/);
    expect(() =>
      ddl.createFunction('f', { source: 'src', lang: 'rust' }),
    ).toThrow(/lang 'rust' is not accepted for source.*cargo build --target wasm32-unknown-unknown --release/);
    const op = ddl.createFunction('f', { source: 'src', lang: 'shamir' });
    expect(op.lang).toBe('shamir');
  });

  it('createFunction keeps wasm lang optional', () => {
    expect(ddl.createFunction('f', { wasm: 'AAEC' })).not.toHaveProperty('lang');
    expect(ddl.createFunction('f', { wasm: 'AAEC', lang: 'wasm' }).lang).toBe('wasm');
    expect(() =>
      ddl.createFunction('f', { wasm: 'AAEC', lang: 'rust' }),
    ).toThrow(TypeError);
    expect(() =>
      ddl.createFunction('f', { wasm: 'AAEC', lang: 'shamir' }),
    ).toThrow(TypeError);
  });

  it('createValidator requires lang shamir for source', () => {
    expect(() =>
      ddl.createValidator('v', { source: 'src' } as never),
    ).toThrow(/lang is required when source is set.*'shamir'/);
    expect(() =>
      ddl.createValidator('v', { source: 'src', lang: 'rust' }),
    ).toThrow(/lang 'rust' is not accepted for source.*cargo build --target wasm32-unknown-unknown --release/);
    expect(ddl.createValidator('v', { source: 'src', lang: 'shamir' }).lang).toBe('shamir');
  });

  it('createValidator keeps wasm lang optional', () => {
    expect(ddl.createValidator('v', { wasm: 'AAEC' })).not.toHaveProperty('lang');
    expect(() =>
      ddl.createValidator('v', { wasm: 'AAEC', lang: 'rust' }),
    ).toThrow(TypeError);
  });

  it('checkFunction rejects lang before HMAC-shaped work (TypeError type)', () => {
    for (const bad of [
      () => ddl.checkFunction({ source: 'src' } as never),
      () => ddl.checkFunction({ source: 'src', lang: 'rust' }),
      () => ddl.createFunction('f', { source: 'src' } as never),
      () => ddl.createValidator('v', { source: 'src' } as never),
    ]) {
      expect(bad).toThrow(TypeError);
    }
  });
});

describe('ddl.alterFunction', () => {
  it.each(['auto', 'now', 'never'] as const)('optimize %s', (optimize) => {
    expect(ddl.alterFunction('f', optimize)).toEqual({
      alter_function: 'f',
      optimize,
    });
  });
});

describe('function type-level checks', () => {
  it('rejects invalid lang/optimize at compile time', () => {
    const _typeChecks = () => {
      // @ts-expect-error 'fast' is not a FunctionOptimize
      ddl.alterFunction('f', 'fast');
      // @ts-expect-error 'cobol' is not a FunctionLang
      ddl.createFunction('f', { wasm: 'x', lang: 'cobol' });
      // @ts-expect-error 'turbo' is not a FunctionOptimize
      ddl.checkFunction({ wasm: 'x', optimize: 'turbo' });
    };
    void _typeChecks;
    expect(true).toBe(true);
  });
});
