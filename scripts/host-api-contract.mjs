#!/usr/bin/env node
// host API 返回体的 TS 类型：从 Rust 类型生成 + 守卫。
//
//   node scripts/host-api-contract.mjs --write      重新生成 schema/host-api-v<N>.d.ts
//   node scripts/host-api-contract.mjs              检查是否与 Rust 一致（守卫用法）
//   node scripts/host-api-contract.mjs --self-test  只跑本脚本的自检
//
// 上游是 crates/dhampir-host-protocol/src/lib.rs：
//   - `HOST_API_VERSION` 决定文件名（host-api-v<N>.d.ts）；
//   - 公开 DTO 由 examples/emit_host_api_schema.rs 经 schemars 导成 JSON Schema；
//   - 这里把 JSON Schema 翻成 TS（复用 timeline-contract 的 tsType）。
//
// 为什么不手写：手写的类型一定会漂。生成 + 每次守卫重导，才守得住。

import { spawnSync } from 'node:child_process';
import { closeSync, existsSync, mkdirSync, openSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { stripBom, tsType } from './timeline-contract.mjs';

export const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
export const HOST_API_SOURCE = 'crates/dhampir-host-protocol/src/lib.rs';

const VERSION_DECL = /pub const HOST_API_VERSION: u32 = (\d+);/;

/** 从源码里读 HOST_API_VERSION；读不到返回 null（不猜）。 */
export function hostApiVersion(sourceText) {
  const match = sourceText.match(VERSION_DECL);
  return match ? Number(match[1]) : null;
}

/** 版本号 -> 文件名主干。 */
export function dtsStem(version) {
  return 'host-api-v' + version;
}

/** 源码里的公开 DTO 名字（struct / enum）。生成的 schema 必须覆盖它们。 */
export function publicTypes(sourceText) {
  const names = [];
  for (const match of sourceText.matchAll(/^pub (?:struct|enum) ([A-Za-z0-9_]+)/gm)) names.push(match[1]);
  return names;
}

/** 整个 host API schema -> .d.ts 文本。 */
export function emitHostApiDts(schema, version) {
  const defs = schema.$defs === undefined ? {} : schema.$defs;
  const lines = [
    '// 本文件由 scripts/host-api-contract.mjs 生成——**不要手改**。',
    '// 上游是 Rust 类型：crates/dhampir-host-protocol/src/lib.rs（HOST_API_VERSION = ' + version + '）。',
    '//',
    '// wasm / worker 两个宿主共用的返回体形状。改形状 = 升 HOST_API_VERSION，再 --write。',
    '',
  ];
  for (const name of Object.keys(defs).sort()) {
    const node = defs[name];
    const isStringEnum =
      Array.isArray(node.enum) && node.enum.every((value) => typeof value === 'string');
    if (isStringEnum) {
      lines.push('export type ' + name + ' = ' + tsType(node, defs) + ';');
      lines.push('');
      continue;
    }
    const isObject =
      node.type === 'object' &&
      node.properties !== undefined &&
      node.additionalProperties === undefined;
    if (isObject) {
      lines.push('export interface ' + name + ' {');
      const required = new Set(Array.isArray(node.required) ? node.required : []);
      for (const key of Object.keys(node.properties).sort()) {
        const optional = required.has(key) ? '' : '?';
        const comment = typeof node.properties[key].description === 'string'
          ? node.properties[key].description.split('\n')[0]
          : '';
        if (comment !== '') lines.push('  /** ' + comment + ' */');
        lines.push('  ' + key + optional + ': ' + tsType(node.properties[key], defs) + ';');
      }
      lines.push('}');
      lines.push('');
      continue;
    }
    lines.push('export type ' + name + ' = ' + tsType(node, defs) + ';');
    lines.push('');
  }
  return lines.join('\n');
}

/** 跑 Rust 示例拿 JSON Schema。cargo 输出走文件重定向（不走管道——受限环境里 pipe 会 EPERM）。 */
export function schemaFromRust() {
  const logDir = join(REPO_ROOT, 'target', 'contract-logs');
  mkdirSync(logDir, { recursive: true });
  const outPath = join(logDir, 'emit_host_api_schema.json');
  const errPath = join(logDir, 'emit_host_api_schema.err');
  const outFd = openSync(outPath, 'w');
  const errFd = openSync(errPath, 'w');
  const result = spawnSync(
    'cargo',
    ['run', '-q', '-p', 'dhampir-host-protocol', '--features', 'json-schema', '--example', 'emit_host_api_schema'],
    { cwd: REPO_ROOT, windowsHide: true, stdio: ['ignore', outFd, errFd] },
  );
  closeSync(outFd);
  closeSync(errFd);
  const readOr = (path) => {
    try {
      return readFileSync(path, 'utf8');
    } catch {
      return '';
    }
  };
  const stderr = readOr(errPath);
  if (result.error) {
    throw new Error('起不来 cargo（emit_host_api_schema）：' + String(result.error.message) +
      (stderr.trim() === '' ? '' : '\n' + stderr.trim().slice(-500)));
  }
  if (result.status !== 0) {
    throw new Error('emit_host_api_schema 退出码 ' + String(result.status) +
      (stderr.trim() === '' ? '' : '\n' + stderr.trim().slice(-800)));
  }
  return stripBom(readOr(outPath)).trim() + '\n';
}

function runSelfTest() {
  let passed = 0;
  const check = (name, ok) => {
    if (!ok) throw new Error('自检失败：' + name);
    passed += 1;
  };
  check('读版本：扫到常量', hostApiVersion('pub const HOST_API_VERSION: u32 = 8;') === 8);
  check('读版本：没有常量 -> null', hostApiVersion('pub const HOST_API_VERSION: u32 = 0') === null);
  check('读版本：写成别的类型不算', hostApiVersion('pub const HOST_API_VERSION: u8 = 8;') === null);
  check('文件名带版本', dtsStem(8) === 'host-api-v8');
  check('公开类型要扫出来', JSON.stringify(publicTypes('pub struct A {}\npub enum B { X }')) === JSON.stringify(['A', 'B']));
  const dts = emitHostApiDts(
    {
      $defs: {
        Issue: {
          type: 'object',
          properties: { code: { type: 'string' }, message: { type: 'string' } },
          required: ['code'],
        },
        ExportState: { type: 'string', enum: ['queued', 'running'] },
      },
    },
    8,
  );
  check('对象出 interface', dts.includes('export interface Issue {'));
  check('必填不带问号', dts.includes('  code: string;'));
  check('可选出问号', dts.includes('  message?: string;'));
  check('枚举出 type', dts.includes('export type ExportState = "queued" | "running";'));
  check('头部带版本', dts.includes('HOST_API_VERSION = 8'));
  console.log('✓ host-api 契约脚本自检通过（' + passed + ' 条断言）');
}

function main() {
  const argv = process.argv.slice(2);
  if (argv.includes('--self-test')) {
    runSelfTest();
    return;
  }

  const write = argv.includes('--write');
  let source;
  try {
    source = readFileSync(join(REPO_ROOT, HOST_API_SOURCE), 'utf8');
  } catch {
    console.error('✗ 读不到 ' + HOST_API_SOURCE);
    process.exitCode = 1;
    return;
  }
  const version = hostApiVersion(source);
  if (version === null) {
    console.error('✗ ' + HOST_API_SOURCE + ' 里找不到 `pub const HOST_API_VERSION: u32 = N;` —— 不猜，直接失败');
    process.exitCode = 1;
    return;
  }

  let schema;
  try {
    schema = JSON.parse(schemaFromRust());
  } catch (error) {
    console.error('✗ ' + String(error.message));
    process.exitCode = 1;
    return;
  }
  const defs = schema.$defs === undefined ? {} : schema.$defs;
  const missing = publicTypes(source).filter((name) => !(name in defs));
  const fresh = emitHostApiDts(schema, version);
  const stem = dtsStem(version);
  const dtsPath = join(REPO_ROOT, 'schema', stem + '.d.ts');

  if (write) {
    writeFileSync(dtsPath, fresh);
    console.log('✓ 已重新生成 schema/' + stem + '.d.ts（' + Object.keys(defs).length + ' 个类型，HOST_API_VERSION = ' + version + '）');
    if (missing.length > 0) {
      console.error('✗ Rust 公开类型没有出现在生成的 schema 里：' + missing.join(', '));
      process.exitCode = 1;
    }
    return;
  }

  const problems = [];
  if (!existsSync(dtsPath)) {
    problems.push('缺少 schema/' + stem + '.d.ts（跑 --write 生成）');
  } else if (stripBom(readFileSync(dtsPath, 'utf8')) !== fresh) {
    problems.push('schema/' + stem + '.d.ts 与当前 Rust 类型不一致——跑 --write');
  }
  if (missing.length > 0) {
    problems.push('Rust 公开类型没有出现在生成的 schema 里：' + missing.join(', '));
  }
  if (problems.length > 0) {
    for (const problem of problems) console.error('  - ' + problem);
    console.error('✗ host API 的 TS 类型与 Rust 不同步');
    process.exitCode = 1;
    return;
  }
  console.log('✓ host API TS 类型与 Rust 一致（HOST_API_VERSION = ' + version + '，' + Object.keys(defs).length + ' 个类型）');
}

// 入口守卫：被 import 时不要执行 CLI。
if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
