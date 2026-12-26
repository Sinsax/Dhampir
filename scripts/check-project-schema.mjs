#!/usr/bin/env node
// 「工程文件契约号」的字面量守卫。
//
// 为什么需要它：N0 把 PROJECT_SCHEMA_VERSION 1 → 2（并删掉 ProjectDoc.view），
// 但 scripts / 工具 / fixture 里散落着 `project_schema: 1` 的旧字面量 —— 它们是
// **喂给底座的工程**，不是注释。升了版本没跟，症状是别的门禁红
// （check-frame-pacing / check-local-backend / check-old-project-baseline）。
// 散落的值不可能靠人记，所以让守卫每次扫。
//
// 判据：
//   * 从 crates/dhampir-timeline/src/project.rs 读 PROJECT_SCHEMA_VERSION；
//   * 扫 .mjs / .js / .html / .json 里的 `project_schema: N` / `"project_schema": N` /
//     `project_schema === N`，值必须等于当前版本；
//   * `*.doc.json` 不许再有顶层 `view` 键（N0 删了 ProjectDoc.view）。
//
// 用法：
//   node scripts/check-project-schema.mjs
//   node scripts/check-project-schema.mjs --self-test

import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
export const PROJECT_RS = 'crates/dhampir-timeline/src/project.rs';

const SKIP_DIR = /(^|[\\/])(target|node_modules|\.git|\.workbuddy[^\\/]*|records|dist)([\\/]|$)/;
const CODE_EXT = new Set(['.mjs', '.js', '.html', '.json']);

/** 从 project.rs 的源码里读 PROJECT_SCHEMA_VERSION；读不到返回 null（不猜）。 */
export function schemaVersion(projectRsText) {
  const match = projectRsText.match(/pub const PROJECT_SCHEMA_VERSION:\s*u32\s*=\s*(\d+)\s*;/);
  return match ? Number(match[1]) : null;
}

/** 一行里的 project_schema 字面量 -> 数字数组（三种写法：对象键、JSON、=== 断言）。 */
export function literalsInLine(line) {
  const found = [];
  for (const match of line.matchAll(/project_schema\s*[:=]\s*(\d+)\b/g)) found.push(Number(match[1]));
  for (const match of line.matchAll(/"project_schema"\s*:\s*(\d+)/g)) found.push(Number(match[1]));
  for (const match of line.matchAll(/project_schema\s*===?\s*(\d+)\b/g)) found.push(Number(match[1]));
  return found;
}

/** 返回问题清单（空 = 通过）。 */
export function literalProblems(text, current) {
  const problems = [];
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i += 1) {
    for (const value of literalsInLine(lines[i])) {
      if (value !== current) {
        problems.push('第 ' + (i + 1) + ' 行写死 project_schema=' + value + '（当前是 ' + current + '）：' + lines[i].trim().slice(0, 120));
      }
    }
  }
  return problems;
}

/** `*.doc.json` 里不许再有顶层 view 键。 */
export function docViewProblems(text) {
  try {
    const value = JSON.parse(text);
    if (value !== null && typeof value === 'object' && Object.prototype.hasOwnProperty.call(value, 'view')) {
      return ['顶层还有已删除的 ProjectDoc.view 键'];
    }
    return [];
  } catch (error) {
    return ['不是合法 JSON：' + String(error && error.message ? error.message : error)];
  }
}

function walk(dir, out) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (SKIP_DIR.test(path + (entry.isDirectory() ? '/' : ''))) continue;
    if (entry.isDirectory()) walk(path, out);
    else if (CODE_EXT.has(entry.name.slice(entry.name.lastIndexOf('.')))) out.push(path);
  }
}

function scan() {
  const projectRs = readFileSync(join(REPO_ROOT, PROJECT_RS), 'utf8');
  const current = schemaVersion(projectRs);
  if (current === null) {
    console.error('  - ' + PROJECT_RS + ' 里找不到 `pub const PROJECT_SCHEMA_VERSION: u32 = N;` —— 不猜，直接失败');
    return null;
  }
  const files = [];
  walk(REPO_ROOT, files);
  const problems = [];
  for (const path of files) {
    const rel = relative(REPO_ROOT, path).replaceAll('\\', '/');
    // 自检里的旧字面量是**样本**，不是工程 —— 跳过自己这一份。
    if (rel === 'scripts/check-project-schema.mjs') continue;
    const text = readFileSync(path, 'utf8');
    for (const problem of literalProblems(text, current)) problems.push(rel + '：' + problem);
    if (path.endsWith('.doc.json')) {
      for (const problem of docViewProblems(text)) problems.push(rel + '：' + problem);
    }
  }
  return { current, files, problems };
}

function runSelfTest() {
  let passed = 0;
  const expect = (name, ok) => {
    if (!ok) throw new Error('自检失败：' + name);
    passed += 1;
  };
  expect('读版本', schemaVersion('pub const PROJECT_SCHEMA_VERSION: u32 = 2;') === 2);
  expect('读不到 -> null', schemaVersion('pub const PROJECT_SCHEMA_VERSION: u8 = 2;') === null);
  expect('对象键 1 -> 报', literalProblems('const d = { project_schema: 1 };', 2).length === 1);
  expect('对象键 2 -> 过', literalProblems('const d = { project_schema: 2 };', 2).length === 0);
  expect('JSON 1 -> 报', literalProblems('{"project_schema": 1}', 2).length === 1);
  expect('JSON 2 -> 过', literalProblems('{"project_schema": 2}', 2).length === 0);
  expect('断言 === 1 -> 报', literalProblems('p.project_schema === 1 && x', 2).length === 1);
  expect('断言 === 2 -> 过', literalProblems('p.project_schema === 2 && x', 2).length === 0);
  expect('无字面量 -> 过', literalProblems('project_schema 工程文件契约（2）', 2).length === 0);
  expect('doc.json 有 view -> 报', docViewProblems('{"project_schema":2,"view":{}}').length === 1);
  expect('doc.json 无 view -> 过', docViewProblems('{"project_schema":2}').length === 0);
  console.log('✓ 工程契约号字面量守卫自检通过（' + passed + ' 条断言）');
}

function main() {
  if (process.argv.includes('--self-test')) { runSelfTest(); return; }
  const result = scan();
  if (result === null) { process.exitCode = 1; return; }
  if (result.problems.length > 0) {
    for (const problem of result.problems) console.error('  - ' + problem);
    console.error('✗ 工程文件契约号的字面量已经漂了（PROJECT_SCHEMA_VERSION = ' + result.current + '）');
    process.exitCode = 1;
    return;
  }
  console.log('✓ 工程文件契约号字面量一致（PROJECT_SCHEMA_VERSION = ' + result.current + '；扫了 ' + result.files.length + ' 个 .mjs/.js/.html/.json）');
}

main();
