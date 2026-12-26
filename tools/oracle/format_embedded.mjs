// TypeScript などに埋め込んだ文書の整形を、Prettier と比べる。
//
//   npm install --ignore-scripts --prefix <作業用のディレクトリ> prettier
//   cargo build --release --example format_embedded
//   node tools/oracle/format_embedded.mjs <作業用のディレクトリ> <ディレクトリ>...
//
// ディレクトリのファイルと、文書の置き場所を変えた見本を使う。先に全体を Prettier で整形し、こちらが何も変えない
// ことを確かめる。次に、文書の空白を崩して、ファイルの全体が Prettier の結果と同じになることを確かめる。

import { execFileSync } from 'node:child_process';
import { globSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join, resolve } from 'node:path';

const [tools, ...directories] = process.argv.slice(2);
const require = createRequire(join(resolve(tools), 'package.json'));
const { format } = require('prettier');

const documents = [
  'query Q($id: ID!, $first: Int = 10) { user(id: $id) { name posts(first: $first, filter: { status: PUBLISHED, title: "a" }) { id } } }',
  '# a\nfragment F on User @x(a: 1) {\n  id # b\n\n\n  name\n}\n\n\n# c\nfragment G on User { id }\n# d',
  '"""\nd\n\n  e\n"""\ntype A implements B & C { "f" a(b: Int, c: [String!]! = ["x"]): Int! }\nunion U = AAAAAAAAAAAAAAAAAAAAAAAAAAAA | BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB | CCCCCCCC\nenum E { X Y }',
];
const places = [
  (gql) => `const a = ${gql};`,
  (gql) => `export default ${gql};`,
  (gql) => `const a = { b: { c: ${gql} }, d: [${gql}, ${gql}] };`,
  (gql) => `useQuery(${gql});`,
  (gql) => `useQuery(${gql}, { variables: { id } });`,
  (gql) => `const { data } = await client.query({ query: ${gql}, variables: { id } });`,
  (gql) => `const a = b ? ${gql} : ${gql};`,
  (gql) => `const a = b && ${gql};`,
  (gql) => `const a = b.c(${gql}).d((e) => ${gql}).f(() => { return ${gql}; });`,
  (gql) => `const a = (b) => ${gql};`,
  (gql) => `class A { static b = ${gql}; c() { if (d) { return [${gql}]; } } }`,
  (gql) => `const a = <A b={${gql}} c="d"><B>{${gql}}</B></A>;`,
  (gql) => `const a = b as C; f(1, g(${gql}, 2), ${gql});`,
  (gql) => `const a = \`x\${${gql}}\`;`,
  (gql) => `const a = { ...${gql}, b: c || ${gql} };`,
  (gql) => `switch (a) { case 1: return ${gql}; default: throw ${gql}; }`,
];
const forms = [
  (text) => `gql\`${text}\``,
  (text) => `graphql\`${text}\``,
  (text) => `/* GraphQL */ \`${text}\``,
  (text) => `graphql(\`${text}\`)`,
  (text) => `graphql(/* GraphQL */ \`${text}\`)`,
  (text) => `gql(\`${text}\`)`,
];
const samples = places.flatMap((place, p) =>
  forms.flatMap((form, f) => documents.map((text, d) => [`見本 ${p}-${f}-${d}.tsx`, place(form(text))])),
);
const files = directories.flatMap((directory) =>
  globSync('**/*.{ts,tsx,js,jsx,mts,cts,mjs,cjs,vue}', {
    cwd: directory,
    exclude: (name) => /^(node_modules|vendor|dist|build|\..*)$/.test(name.split('/').at(-1)),
  }).map((name) => [join(directory, name), readFileSync(join(directory, name), 'utf8')]),
).filter(([name, source]) => !name.endsWith('.min.js') && /gql|graphql/i.test(source));

const pretty = async (name, source) => {
  try {
    return await format(source, { filepath: name, endOfLine: 'auto' });
  } catch (error) {
    if (error.name !== 'SyntaxError' && !error.cause) throw error;
    return null;
  }
};
const ours = (inputs) =>
  JSON.parse(
    execFileSync('target/release/examples/format_embedded', {
      input: JSON.stringify(inputs),
      maxBuffer: 2 ** 30,
    }),
  );

/// 改行に意味のあるものがなければ、1 行にまとめる。あれば、字下げを除く。
const crumple = (text) =>
  /#|"""/.test(text) ? text.replace(/\n[ \t]+/g, '\n') : text.replace(/\s+/g, ' ');

const clean = [];
for (const [name, source] of [...samples, ...files]) {
  const text = await pretty(name, source);
  if (text !== null) clean.push([name, text]);
}
const settled = ours(clean);
const crumpled = clean.map(([name, text], at) => {
  let bytes = Buffer.from(text);
  for (const [start, end] of settled[at][1].toReversed()) {
    const inner = crumple(bytes.subarray(start, end).toString());
    bytes = Buffer.concat([bytes.subarray(0, start), Buffer.from(inner), bytes.subarray(end)]);
  }
  return [name, bytes.toString()];
});
const again = ours(crumpled);

let sections = 0;
let formatted = 0;
let different = 0;
let changed = 0;
const compare = (name, what, theirs, own) => {
  if (theirs === own) return;
  different += 1;
  const [left, right] = [theirs.split('\n'), own.split('\n')];
  const first = left.findIndex((line, n) => line !== right[n]);
  console.log(`${name}:${first + 1} ${what}`);
  console.log(`  Prettier: ${JSON.stringify(left.slice(first, first + 3))}`);
  console.log(`  こちら:   ${JSON.stringify(right.slice(first, first + 3))}`);
};
for (const [at, [name, text]] of clean.entries()) {
  sections += settled[at][2];
  formatted += settled[at][1].length;
  changed += text !== crumpled[at][1];
  compare(name, '整形済みのものを変える', text, settled[at][0]);
  compare(name, '崩したものが違う', await pretty(name, crumpled[at][1]), again[at][0]);
}
console.log(`${clean.length} ファイルの ${sections} 個の文書のうち ${formatted} 個を整形し（崩したファイルは ${changed}）、違いは ${different} 個`);
