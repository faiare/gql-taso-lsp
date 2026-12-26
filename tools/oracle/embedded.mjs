// ディレクトリの下の TypeScript・JavaScript から見つけた GraphQL の範囲を、TypeScript の構文木から見つけた
// ものと比べる。
//
//   (cd tools/oracle && npm install --ignore-scripts)
//   cargo build --release --example sections && node tools/oracle/embedded.mjs [--all] <ディレクトリ>...
//
// 構文の誤りのあるファイルは、どちらの読み方も決められないので比べない。`--all` なら、GraphQL を含まない
// ファイルの後ろにも `` gql`{ a }` `` を足して読み、途中で迷子にならないことを確かめる。
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { extname, join } from 'node:path';
import ts from 'typescript';

const root = new URL('../../', import.meta.url).pathname;
const readsAll = process.argv.includes('--all');
const directories = process.argv.slice(2).filter((argument) => !argument.startsWith('--'));
const kinds = {
  '.ts': ts.ScriptKind.TS, '.mts': ts.ScriptKind.TS, '.cts': ts.ScriptKind.TS,
  '.tsx': ts.ScriptKind.TSX, '.js': ts.ScriptKind.JSX, '.jsx': ts.ScriptKind.JSX,
  '.mjs': ts.ScriptKind.JSX, '.cjs': ts.ScriptKind.JSX,
};

const files = [];
const collect = (directory) => {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) {
      // 依存パッケージは、それを指して頼まれたときだけ読む。
      if (!entry.name.startsWith('.') && entry.name !== 'node_modules') collect(path);
    } else if (entry.isFile() && kinds[extname(entry.name)] !== undefined) {
      files.push(path);
    }
  }
};
directories.forEach(collect);

const isName = (node) => ts.isIdentifier(node) && ['gql', 'graphql'].includes(node.text);
const isTag = (node) =>
  isName(node) || (ts.isPropertyAccessExpression(node) && (isName(node.name) || isName(node.expression)));

/// GraphQL の書かれたテンプレートと文字列の、範囲と `${…}` の範囲。UTF-16 で数える。
function expected(file) {
  const found = [];
  const { text } = file;
  const add = (node) => {
    if (node.parent && ts.isBinaryExpression(node.parent)
      && node.parent.operatorToken.kind === ts.SyntaxKind.PlusToken) return;
    const holes = ts.isTemplateExpression(node)
      ? node.templateSpans.map(({ literal }, at, spans) => {
        const before = at ? spans[at - 1].literal : node.head;
        return [before.end - 2, literal.getStart(file) + 1];
      })
      : [];
    found.push([[node.getStart(file) + 1, node.end - 1], holes]);
  };
  const isTemplate = (node) => ts.isNoSubstitutionTemplateLiteral(node) || ts.isTemplateExpression(node);
  const visit = (node) => {
    if (ts.isTaggedTemplateExpression(node) && isTag(node.tag)) {
      add(node.template);
    } else if (isTemplate(node) && !(node.parent && ts.isTaggedTemplateExpression(node.parent))) {
      const { parent } = node;
      const isCalled = ts.isCallExpression(parent) && isName(parent.expression) && parent.arguments[0] === node;
      const comments = ts.getLeadingCommentRanges(text, node.pos) ?? [];
      const last = comments.at(-1) ?? (ts.getTrailingCommentRanges(text, node.pos) ?? []).at(-1);
      const isMarked = last && /^\/\*\s*graphql\s*\*\/$/i.test(text.slice(last.pos, last.end));
      const isCommented = /^\s*#graphql(?![\w$])/.test(text.slice(node.getStart(file) + 1, node.end));
      if (isCalled || isMarked || isCommented) add(node);
    } else if (ts.isStringLiteral(node) && node.parent && ts.isCallExpression(node.parent)
      && isName(node.parent.expression) && node.parent.arguments[0] === node) {
      const written = text.slice(node.getStart(file) + 1, node.end - 1);
      if (!written.includes('\\') && written.includes('{') && /^\s*[A-Za-z{"#]/.test(written)) add(node);
    }
    ts.forEachChild(node, visit);
  };
  visit(file);
  return found.sort(([a], [b]) => a[0] - b[0]);
}

const work = mkdtempSync(join(tmpdir(), 'gql-taso-lsp-'));
const compared = [];
let skipped = 0;
try {
  for (const path of files) {
    const source = readFileSync(path, 'utf8');
    if (source.length > 4 << 20) continue;
    const mentions = /gql|graphql|GraphQL/.test(source);
    if (!mentions && !readsAll) continue;
    // 終わりが行のコメントでも、文の途中でもよいように足す。
    const text = readsAll ? `${source}\n;gql\`{ a }\`;\n` : source;
    const file = ts.createSourceFile(path, text, ts.ScriptTarget.Latest, true, kinds[extname(path)]);
    if (file.parseDiagnostics.length) {
      skipped++;
      continue;
    }
    // `.d.ts` のような長い拡張子も、終わりだけを見る。
    const copy = readsAll ? join(work, `${compared.length}${extname(path)}`) : path;
    if (readsAll) writeFileSync(copy, text);
    const found = expected(file);
    // UTF-16 の位置を、バイトの位置にする。
    let units = 0;
    let bytes = 0;
    const places = new Map();
    for (const place of [...new Set(found.flat(3))].sort((a, b) => a - b)) {
      bytes += Buffer.byteLength(text.slice(units, place));
      units = place;
      places.set(place, bytes);
    }
    const inBytes = found.map(([range, holes]) => [
      range.map((at) => places.get(at)), holes.map((hole) => hole.map((at) => places.get(at))),
    ]);
    compared.push({ path, copy, expected: inBytes });
  }
  const run = spawnSync(`${root}target/release/examples/sections`, {
    input: JSON.stringify(compared.map(({ copy }) => copy)),
    maxBuffer: 1 << 28,
  });
  if (run.status !== 0) throw new Error(String(run.stderr));
  const ours = JSON.parse(run.stdout);
  let sections = 0;
  let different = 0;
  compared.forEach(({ path, expected }, at) => {
    sections += expected.length;
    if (JSON.stringify(ours[at]) === JSON.stringify(expected)) return;
    different++;
    if (different <= 15) {
      console.log(`${path}\n  TypeScript: ${JSON.stringify(expected).slice(0, 200)}\n  見つけたもの: ${JSON.stringify(ours[at]).slice(0, 200)}`);
    }
  });
  console.log(`${compared.length} ファイルの ${sections} 個のうち、食い違うファイル ${different} 個（誤りがあり比べないもの ${skipped} 個）`);
  process.exitCode = different ? 1 : 0;
} finally {
  rmSync(work, { recursive: true });
}
