// ディレクトリの下の .graphql をまとめて公式の実装で検証し、誤りを「ファイル:行:列: 文」で書き出す。
// 診断の期待を書くときの確認に使う。
//
//   node tools/oracle/validate.mjs <ディレクトリ>
import { globSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { buildASTSchema, Kind, parse, Source, validate, validateSchema } from 'graphql';
import { validateSDL } from 'graphql/validation/validate.js';

const directory = process.argv[2];
const files = globSync('**/*.{graphql,gql,graphqls}', { cwd: directory }).sort();
const definitions = [];
const report = (error) => {
  const at = error.locations?.[0];
  console.log(`${error.source?.name ?? '?'}:${at?.line}:${at?.column}: ${error.message}`);
};
for (const file of files) {
  try {
    definitions.push(...parse(new Source(readFileSync(join(directory, file), 'utf8'), file)).definitions);
  } catch (error) {
    report(error);
  }
}
const isExecutable = ({ kind }) =>
  kind === Kind.OPERATION_DEFINITION || kind === Kind.FRAGMENT_DEFINITION;
const system = { kind: Kind.DOCUMENT, definitions: definitions.filter((node) => !isExecutable(node)) };
const queries = { kind: Kind.DOCUMENT, definitions: definitions.filter(isExecutable) };
const errors = validateSDL(system);
errors.forEach(report);
if (errors.length === 0) {
  const schema = buildASTSchema(system, { assumeValidSDL: true });
  const invalid = validateSchema(schema);
  invalid.forEach(report);
  if (invalid.length === 0) validate(schema, queries, undefined, { maxErrors: Infinity }).forEach(report);
}
