// 仕様の全部入りの文書を少しずつ壊し、構文の誤りとするかどうかを、公式の実装と比べる。
//
//   (cd tools/oracle && npm install --ignore-scripts)
//   cargo build --release --example accepts && node tools/oracle/syntax.mjs [個数]
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { parse, Lexer, Source } from 'graphql';

const root = new URL('../../', import.meta.url).pathname;
const sink = readFileSync(`${root}tests/fixtures/syntax/kitchen_sink.graphql`, 'utf8');

const lexer = new Lexer(new Source(sink));
const tokens = [];
for (let token = lexer.advance(); token.kind !== '<EOF>'; token = lexer.advance()) {
  tokens.push(sink.slice(token.start, token.end));
}
// 定義ごとに分け、1 つか 2 つずつ壊す。
const document = parse(sink);
const pieces = document.definitions.map(({ loc }) => {
  const own = new Lexer(new Source(sink.slice(loc.start, loc.end)));
  const found = [];
  for (let token = own.advance(); token.kind !== '<EOF>'; token = own.advance()) {
    found.push(own.source.body.slice(token.start, token.end));
  }
  return found;
});

// 同じ種から、いつも同じ列を作る。
let seed = 20261226;
const random = (limit) => {
  seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff;
  return Math.floor((seed / 0x80000000) * limit);
};
const documents = [sink];
const count = Number(process.argv[2] ?? 60000);
while (documents.length < count) {
  const piece = [...pieces[random(pieces.length)]];
  for (let turn = 0; turn <= random(2); turn++) {
    const at = random(piece.length);
    const other = tokens[random(tokens.length)];
    [
      () => piece.splice(at, 1),
      () => piece.splice(at, 0, other),
      () => piece.splice(at, 1, other),
      () => piece.splice(at, 0, piece[at]),
      () => piece.splice(at, 2, piece[at + 1] ?? '', piece[at]),
    ][random(5)]();
  }
  documents.push(piece.join(random(2) ? ' ' : '\n'));
}
const run = spawnSync(`${root}target/release/examples/accepts`, {
  input: JSON.stringify(documents),
  maxBuffer: 1 << 28,
});
if (run.status !== 0) throw new Error(String(run.stderr));
const ours = JSON.parse(run.stdout);
let different = 0;
let accepted = 0;
documents.forEach((source, at) => {
  let error;
  try {
    parse(source);
    accepted++;
  } catch (thrown) {
    error = thrown;
  }
  if (ours[at] !== !error) {
    different++;
    if (different <= 15) {
      console.log(`--- ${ours[at] ? '通したが、誤り' : '誤りとしたが、正しい'}: ${error?.message ?? ''}\n${source}`);
    }
  }
});
console.log(`${documents.length} 個のうち、正しいもの ${accepted} 個、食い違い ${different} 個`);
process.exit(different ? 1 : 0);
