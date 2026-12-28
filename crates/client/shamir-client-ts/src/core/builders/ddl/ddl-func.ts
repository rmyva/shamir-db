/**
 * DDL function & validator builders — stored functions, validators and
 * their bindings/folders. Split out of the former monolithic
 * `builders/ddl.ts`.
 */

import type {
  WriteOpKind,
  CreateFunctionOp,
  DropFunctionOp,
  RenameFunctionOp,
  DescribeFunctionOp,
  ExportFunctionOp,
  CheckFunctionOp,
  AlterFunctionOp,
  FunctionLang,
  FunctionOptimize,
  CreateValidatorOp,
  DropValidatorOp,
  RenameValidatorOp,
  BindValidatorOp,
  UnbindValidatorOp,
  ListValidatorsOp,
  CreateFunctionFolderOp,
  RenameFunctionFolderOp,
  ListOp,
  HmacSigner,
} from '../../types/schema/ddl.js';
import { repoOrDefault } from './ddl-schema.js';
import { canonicalBatchOp } from '../../protocol/hmac.js';

const RUST_LANG_GUIDANCE =
  "build with `cargo build --target wasm32-unknown-unknown --release` and upload the wasm module";

/**
 * Caller-side `lang` requirement (canonical defaults are UNCHANGED):
 * a `source` spec REQUIRES `lang: 'shamir'` (the only accepted value);
 * a `wasm` module keeps `lang` optional (`'wasm'` when present).
 * `'rust'` is refused with wasm-build guidance.
 */
function requireLangForSource(
  api: string,
  lang: FunctionLang | undefined,
  hasSource: boolean,
  hasWasm: boolean,
): void {
  if (hasSource) {
    if (lang === undefined) {
      throw new TypeError(
        `${api}: lang is required when source is set — the only accepted value is 'shamir'`,
      );
    }
    if (lang === 'rust') {
      throw new TypeError(
        `${api}: lang 'rust' is not accepted for source — the only accepted value is 'shamir'; ${RUST_LANG_GUIDANCE}`,
      );
    }
    if (lang !== 'shamir') {
      throw new TypeError(
        `${api}: lang '${lang}' is not accepted for source — the only accepted value is 'shamir'`,
      );
    }
  } else if (hasWasm && lang !== undefined && lang !== 'wasm') {
    if (lang === 'rust') {
      throw new TypeError(
        `${api}: lang 'rust' is not accepted for wasm — the only accepted value is 'wasm'; ${RUST_LANG_GUIDANCE}`,
      );
    }
    throw new TypeError(
      `${api}: lang '${lang}' is not accepted for wasm — the only accepted value is 'wasm'`,
    );
  }
}


/** Create (or replace) a stored function. */
export function createFunction(
  name: string,
  opts?: {
    source?: string;
    wasm?: string;
    /**
     * Source language; REQUIRED (must be `'shamir'`) when `source` is set,
     * optional (`'wasm'`) for `wasm`. Set on the op only when defined.
     */
    lang?: FunctionLang;
    /** Optimization policy; set on the op only when defined. */
    optimize?: FunctionOptimize;
    replace?: boolean;
    /** `"public"` or `"private"` (absent → `"private"`). */
    visibility?: string;
    /** `"invoker"` or `"definer"` (absent → `"invoker"`). `"definer"` requires `hmac`. */
    security?: string;
    /** OS-seeded env-var secret grants. Non-empty requires `hmac`. */
    secret_grants?: string[];
    /** Network grants included in canonical confirmation; alone does not require HMAC. */
    net_grants?: string[];
    /** Hex HMAC tag; required when definer, grants, or replace is set. */
    hmac?: string;
    /** The connected client: it tags the op when `hmac` is absent. */
    signer?: HmacSigner;
  },
): CreateFunctionOp {
  requireLangForSource('create_function', opts?.lang, opts?.source !== undefined, opts?.wasm !== undefined);
  const op: CreateFunctionOp = {
    create_function: name,
    replace: opts?.replace ?? false,
  };
  if (opts?.source !== undefined) op.source = opts.source;
  if (opts?.wasm !== undefined) op.wasm = opts.wasm;
  if (opts?.lang !== undefined) op.lang = opts.lang;
  if (opts?.optimize !== undefined) op.optimize = opts.optimize;
  if (opts?.visibility !== undefined) op.visibility = opts.visibility;
  if (opts?.security !== undefined) op.security = opts.security;
  if (opts?.secret_grants !== undefined && opts.secret_grants.length > 0) op.secret_grants = opts.secret_grants;
  if (opts?.net_grants !== undefined) op.net_grants = opts.net_grants;
  if (opts?.hmac !== undefined) op.hmac = opts.hmac;
  else if (opts?.signer !== undefined) op.hmac = opts.signer.hmacTagHex(canonicalBatchOp('', op));
  if ((opts?.security === 'definer' || (opts?.secret_grants?.length ?? 0) > 0 || opts?.replace === true) && !op.hmac) {
    throw new TypeError('HMAC required for gated function creation: pass { signer: client }');
  }
  return op;
}

/** Drop a stored function (HMAC-gated): pass the client as `signer`, or a tag. */
export function dropFunction(
  name: string,
  opts?: { if_exists?: boolean; hmac?: string; signer?: HmacSigner },
): DropFunctionOp {
  const op: DropFunctionOp = { drop_function: name };
  if (opts?.if_exists) op.if_exists = true;
  if (opts?.hmac !== undefined) op.hmac = opts.hmac;
  else if (opts?.signer !== undefined) op.hmac = opts.signer.hmacTagHex(canonicalBatchOp('', op));
  if (!op.hmac) throw new TypeError('HMAC required for drop_function: pass { signer: client }');
  return op;
}

/** Rename a stored function. */
export function renameFunction(
  oldName: string,
  newName: string,
): RenameFunctionOp {
  return { rename_function: oldName, to: newName };
}

/** Describe a stored function (lang, hash, tier, state). */
export function describeFunction(name: string): DescribeFunctionOp {
  return { describe_function: name };
}

/** Export a stored function's wasm (base64) and source. */
export function exportFunction(name: string): ExportFunctionOp {
  return { export_function: name };
}

/** Validate a function without storing it; exactly one of `wasm` or `source`. */
export function checkFunction(opts: {
  /**
   * Source language; REQUIRED (must be `'shamir'`) when `source` is set,
   * optional (`'wasm'`) for `wasm`.
   */
  lang?: FunctionLang;
  /** Base64-encoded wasm module. */
  wasm?: string;
  source?: string;
  optimize?: FunctionOptimize;
}): CheckFunctionOp {
  if (opts.wasm === undefined && opts.source === undefined) {
    throw new TypeError('check_function requires exactly one of wasm or source');
  }
  if (opts.wasm !== undefined && opts.source !== undefined) {
    throw new TypeError('check_function requires exactly one of wasm or source');
  }
  requireLangForSource('check_function', opts.lang, opts.source !== undefined, opts.wasm !== undefined);
  const check: CheckFunctionOp['check_function'] = {};
  if (opts.lang !== undefined) check.lang = opts.lang;
  if (opts.wasm !== undefined) check.wasm = opts.wasm;
  if (opts.source !== undefined) check.source = opts.source;
  if (opts.optimize !== undefined) check.optimize = opts.optimize;
  return { check_function: check };
}

/** Change a stored function's optimization policy. */
export function alterFunction(
  name: string,
  optimize: FunctionOptimize,
): AlterFunctionOp {
  return { alter_function: name, optimize };
}

/** Create (or replace) a validator. */
export function createValidator(
  name: string,
  opts?: {
    source?: string;
    wasm?: string;
    /**
     * Source language; REQUIRED (must be `'shamir'`) when `source` is set,
     * optional (`'wasm'`) for `wasm`.
     */
    lang?: FunctionLang;
    replace?: boolean;
    hmac?: string;
    /** The connected client: it tags the op when `hmac` is absent. */
    signer?: HmacSigner;
  },
): CreateValidatorOp {
  requireLangForSource('create_validator', opts?.lang, opts?.source !== undefined, opts?.wasm !== undefined);
  const op: CreateValidatorOp = {
    create_validator: name,
    replace: opts?.replace ?? false,
  };
  if (opts?.source !== undefined) op.source = opts.source;
  if (opts?.wasm !== undefined) op.wasm = opts.wasm;
  if (opts?.lang !== undefined) op.lang = opts.lang;
  if (opts?.hmac !== undefined) op.hmac = opts.hmac;
  else if (opts?.signer !== undefined) op.hmac = opts.signer.hmacTagHex(canonicalBatchOp('', op));
  if (opts?.replace && !op.hmac) throw new TypeError('HMAC required for validator replacement: pass { signer: client }');
  return op;
}

/** Drop a validator (HMAC-gated): pass the client as `signer`, or a tag. */
export function dropValidator(
  name: string,
  opts?: { if_exists?: boolean; hmac?: string; signer?: HmacSigner },
): DropValidatorOp {
  const op: DropValidatorOp = { drop_validator: name };
  if (opts?.if_exists) op.if_exists = true;
  if (opts?.hmac !== undefined) op.hmac = opts.hmac;
  else if (opts?.signer !== undefined) op.hmac = opts.signer.hmacTagHex(canonicalBatchOp('', op));
  if (!op.hmac) throw new TypeError('HMAC required for drop_validator: pass { signer: client }');
  return op;
}

/** Rename a validator. */
export function renameValidator(
  oldName: string,
  newName: string,
): RenameValidatorOp {
  return { rename_validator: oldName, to: newName };
}

/** Bind a validator to a table on specified write operations. */
export function bindValidator(
  name: string,
  table: string,
  ops: WriteOpKind[],
  priority: number,
  opts: {
    db: string;
    repo?: string;
  },
): BindValidatorOp {
  return {
    bind_validator: name,
    db: opts.db,
    repo: repoOrDefault(opts.repo),
    table,
    ops,
    priority,
  };
}

/** Unbind a validator from a table. */
export function unbindValidator(
  name: string,
  opts: {
    db: string;
    repo?: string;
    table: string;
  },
): UnbindValidatorOp {
  return {
    unbind_validator: name,
    db: opts.db,
    repo: repoOrDefault(opts.repo),
    table: opts.table,
  };
}

/** List validator bindings for a table. */
export function listValidators(
  table: string,
  opts: {
    db: string;
    repo?: string;
  },
): ListValidatorsOp {
  return {
    list_validators: table,
    db: opts.db,
    repo: repoOrDefault(opts.repo),
  };
}

/** Create a function folder by path segments. */
export function createFunctionFolder(
  segments: string[],
): CreateFunctionFolderOp {
  return { create_function_folder: segments };
}

/** Rename a function folder (and its descendant subtree) by path segments. */
export function renameFunctionFolder(
  from: string[],
  to: string[],
): RenameFunctionFolderOp {
  return { rename_function_folder: from, to };
}

export function listFunctions(opts?: { folder?: string }): ListOp {
  const op: ListOp = { list: 'functions' };
  if (opts?.folder !== undefined) {
    (op as { list: 'functions'; folder?: string }).folder = opts.folder;
  }
  return op;
}

export function listValidators_(): ListOp {
  return { list: 'validators' };
}

export function listFunctionFolders(opts?: { parent?: string }): ListOp {
  const op: ListOp = { list: 'function_folders' };
  if (opts?.parent !== undefined) {
    (op as { list: 'function_folders'; parent?: string }).parent =
      opts.parent;
  }
  return op;
}
