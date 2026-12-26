// 正しいスキーマとクエリを少しずつ壊し、規則ごとの誤りの有無を、公式の実装と比べる。
//
//   (cd tools/oracle && npm install --ignore-scripts)
//   cargo build --release --example diagnose && node tools/oracle/rules.mjs [個数] [種]
//
// わざと変えた所は、下の `isIntended` に理由を書いて除く。
import { spawnSync } from 'node:child_process';
import { buildASTSchema, Lexer, parse, Source, specifiedRules, validate, validateSchema } from 'graphql';
import { specifiedSDLRules } from 'graphql/validation/specifiedRules.js';
import { validateSDL } from 'graphql/validation/validate.js';

const root = new URL('../../', import.meta.url).pathname;

// `pick` の引数に `!` を付けると、公式の実装は `@oneOf` に渡す変数の誤りを見逃す（`TypeInfo` の親の型から
// `!` を外さない）。仕様の例では誤りなので、`!` を付けずに比べる。
const SCHEMA = `
schema { query: Query mutation: Mutation subscription: Subscription }
type Query {
  node(id: ID!): Node
  users(first: Int = 10, filter: UserFilter, order: [Order!]): [User!]!
  search(text: String!, in: [Kind!] = [USER]): [Result]
  named: Named
  count(by: By): Int!
  pick(one: Pick): String
}
type Mutation { save(input: SaveInput!): User remove(id: ID!, force: Boolean = false): Boolean }
type Subscription { saved(id: ID): User removed: ID }
interface Node { id: ID! }
interface Named implements Node { id: ID! name(short: Boolean): String }
interface Lonely implements Node { id: ID! alone: Boolean }
type User implements Named & Node {
  id: ID!
  name(short: Boolean, upper: Boolean = false): String
  role: Role!
  posts(first: Int!, tags: [String]): [Post!]!
  friend: User
  score: Float @deprecated(reason: "old")
}
type Post implements Node { id: ID! title: String! author: User! name: Int kind: Kind }
type Tag { name: String! posts: [Post] }
union Result = User | Post | Tag
extend union Result = Comment
type Comment { id: ID! body: String on: Post }
enum Role { ADMIN MEMBER GUEST }
enum Kind { USER POST }
extend enum Kind { TAG }
input UserFilter { role: Role = MEMBER and: [UserFilter!] name: StringFilter ids: [ID!] }
input StringFilter { eq: String @deprecated like: String! = "%" not: StringFilter }
input Range { from: Int to: Bound = { value: 1 } }
input Bound { value: Int! = 0 range: Range = { from: 1, to: null } inner: Bound }
input Order { by: Kind! desc: Boolean! = false }
input SaveInput { id: ID name: String! role: Role! filter: UserFilter score: Float }
input Pick @oneOf { id: ID name: String order: Order }
extend type Post { tags(first: Int): [Tag!] }
scalar Date @specifiedBy(url: "https://example.com/date")
scalar By
directive @log(level: Int = 1, to: String) on FIELD | QUERY | FRAGMENT_SPREAD | VARIABLE_DEFINITION
directive @tag(name: String!) repeatable on FIELD | OBJECT | FIELD_DEFINITION | INPUT_FIELD_DEFINITION | ENUM_VALUE | ARGUMENT_DEFINITION | INTERFACE
directive @once on OBJECT | FIELD_DEFINITION | ENUM | FRAGMENT_DEFINITION | INLINE_FRAGMENT
`;
const QUERY = `
query Users($first: Int, $filter: UserFilter, $role: Role = ADMIN, $names: [String!], $flag: Boolean!) @log {
  users(first: $first, filter: $filter) { ...UserParts role friend { id score } }
  other: users(filter: { role: $role, and: [{ name: { eq: "a" } }] }, order: [{ by: POST }]) {
    posts(first: 1, tags: $names) @include(if: $flag) { title author { id } }
  }
}
query Search($text: String!, $in: [Kind!] = [POST], $id: ID!, $n: Int! = 3, $short: Boolean) {
  search(text: $text, in: $in) {
    __typename
    ... on User { id name posts(first: $n) { id } }
    ... on Post { id title }
    ... on Node { id }
    ... on Tag @once { label: name }
    ...PostParts
  }
  node(id: $id) { id ... on Named { nick: name(short: true) } ...UserParts @log(level: 2) }
  named { id name(short: $short) ... on User { score } }
}
query Pick($id: ID!, $by: By, $order: Order!) {
  count(by: $by)
  a: pick(one: { id: $id }) @tag(name: "x") @tag(name: "y")
  b: pick(one: { order: $order })
  c: pick(one: { name: "x" })
  __schema { queryType { name } }
}
mutation Save($input: SaveInput!, $score: Float = 1) {
  save(input: $input) { id score }
  more: save(input: { name: "a", role: GUEST, score: $score, filter: { ids: ["1", 2] } }) { ...UserParts }
  remove(id: 3, force: true)
}
subscription OnSaved($id: ID) { saved(id: $id) { ...UserParts posts(first: 3) { ...PostParts } } }
fragment UserParts on User { id name role friend { ...FriendParts } }
fragment FriendParts on User @once { id name friend { id } posts(first: 2) { ...PostParts } }
fragment PostParts on Post { id title author { id role } number: name kind tags(first: 1) { name } }
`;

// 規則と、こちらの誤りの `code`。
const CODES = {
  FieldsOnCorrectTypeRule: ['unknown-field'],
  FragmentsOnCompositeTypesRule: ['invalid-fragment-type'],
  KnownArgumentNamesOnDirectivesRule: ['unknown-argument'],
  KnownArgumentNamesRule: ['unknown-argument'],
  KnownDirectivesRule: ['unknown-directive', 'misplaced-directive'],
  KnownFragmentNamesRule: ['unknown-fragment'],
  KnownOperationTypesRule: ['unsupported-operation'],
  KnownTypeNamesRule: ['unknown-type'],
  LoneAnonymousOperationRule: ['lone-anonymous-operation'],
  LoneSchemaDefinitionRule: ['duplicate-schema'],
  NoFragmentCyclesRule: ['fragment-cycle'],
  NoUndefinedVariablesRule: ['undefined-variable'],
  NoUnusedFragmentsRule: ['unused-fragment'],
  NoUnusedVariablesRule: ['unused-variable'],
  OverlappingFieldsCanBeMergedRule: ['conflicting-fields'],
  PossibleFragmentSpreadsRule: ['impossible-fragment'],
  PossibleTypeExtensionsRule: ['unknown-type', 'mismatched-extension'],
  ProvidedRequiredArgumentsOnDirectivesRule: ['missing-argument'],
  ProvidedRequiredArgumentsRule: ['missing-argument'],
  ScalarLeafsRule: ['missing-selection', 'unexpected-selection'],
  SingleFieldSubscriptionsRule: ['subscription-root'],
  UniqueArgumentDefinitionNamesRule: ['duplicate-argument'],
  UniqueArgumentNamesRule: ['duplicate-argument'],
  UniqueDirectiveNamesRule: ['duplicate-directive'],
  UniqueDirectivesPerLocationRule: ['repeated-directive'],
  UniqueEnumValueNamesRule: ['duplicate-enum-value'],
  UniqueFieldDefinitionNamesRule: ['duplicate-field'],
  UniqueFragmentNamesRule: ['duplicate-fragment'],
  UniqueInputFieldNamesRule: ['duplicate-input-field'],
  UniqueOperationNamesRule: ['duplicate-operation'],
  UniqueOperationTypesRule: ['duplicate-root'],
  UniqueTypeNamesRule: ['duplicate-type'],
  UniqueVariableNamesRule: ['duplicate-variable'],
  ValuesOfCorrectTypeRule: ['invalid-value', 'unknown-enum-value', 'unknown-input-field', 'missing-input-field', 'one-of'],
  VariablesAreInputTypesRule: ['invalid-variable-type'],
  VariablesInAllowedPositionRule: ['mismatched-variable'],
};
// `validateSchema` は規則に分かれていないので、文で見分ける。
const MESSAGES = [
  [/root type must be Object/, 'invalid-root-type'],
  [/root types must be different/, 'duplicate-root-type'],
  [/cannot be deprecated\.$/, 'deprecated-required'],
  [/must not be deprecated\.$/, 'deprecated-implementation'],
  [/has invalid default value/, 'default'],
  [/must not begin with "__"/, 'reserved-name'],
  [/must define one or more/, 'empty-type'],
  [/must be Output Type/, 'invalid-field-type'],
  [/must be Input Type/, 'invalid-input-type'],
  [/must only implement Interface/, 'invalid-interface'],
  [/circular reference.*default value/, 'default-cycle'],
  [/circular reference/, 'interface-cycle'],
  [/can only implement .* once/, 'duplicate-interface'],
  [/Interface field argument .* expected but/, 'missing-interface-argument'],
  [/Interface field argument .* expects type/, 'mismatched-interface-argument'],
  [/Interface field .* expected but/, 'missing-interface-field'],
  [/Interface field .* expects type/, 'mismatched-interface-field'],
  [/must not be required type/, 'required-extra-argument'],
  [/because it is implemented by/, 'missing-interface'],
  [/type .* once\.$/, 'duplicate-member'],
  [/can only include Object types/, 'invalid-member'],
  [/^OneOf input field/, 'one-of-field'],
  [/cannot be provided a finite value/, 'input-cycle'],
  [/Query root type must be provided/, null],
];
const SCHEMA_CODES = [...new Set(MESSAGES.map(([, code]) => code).filter(Boolean))].filter((code) => code !== 'default');
const VALUE_CODES = CODES.ValuesOfCorrectTypeRule;

// 仕様の草案にない規則と、言語サーバーに合わない規則は比べない。
const isCompared = ({ name }) => name in CODES;

const official = (text, schema) => {
  const document = parse(text, { allowEmptySelectionSets: true });
  const found = new Set();
  const compared = new Set();
  const run = (rules, check) => {
    for (const rule of rules.filter(isCompared)) {
      const codes = CODES[rule.name];
      const errors = check(rule);
      compared.add(codes.join());
      if (errors.length) found.add(codes.join());
    }
  };
  if (schema) {
    run(specifiedRules, (rule) => validate(schema, document, [rule], { maxErrors: Infinity }));
    return { found, compared };
  }
  run(specifiedSDLRules, (rule) => validateSDL(document, null, [rule]));
  if (found.size) return { found, compared };
  for (const code of SCHEMA_CODES) compared.add(code);
  compared.add('default');
  // 組み立てられないものは、`validateSDL` が見逃した誤り。
  let built;
  try {
    built = buildASTSchema(document, { assumeValidSDL: true });
  } catch {
    return null;
  }
  let invalid;
  try {
    invalid = validateSchema(built);
  } catch {
    // 入力の型でないものに既定の値があると、公式の実装は止まる。
    return null;
  }
  for (const { message } of invalid) {
    const known = MESSAGES.find(([pattern]) => pattern.test(message));
    if (!known) throw new Error(`知らない文: ${message}`);
    if (known[1]) found.add(known[1]);
  }
  return { found, compared };
};

// わざと変えた所。理由を返す。
const isIntended = (group, isExtra, theirs, ours, isQuery, text) => {
  const has = (...codes) => codes.some((code) => ours.has(code));
  if (group === 'unused-variable' && !isExtra && has('unknown-fragment', 'duplicate-fragment')) {
    return '見つからないフラグメントの中で、使っているかもしれない';
  }
  if (group === 'unused-fragment' && !isExtra) {
    return '使われていないフラグメントの中で広げていれば、使っているとみなす';
  }
  if (group === 'mismatched-variable' && !isExtra && has('duplicate-variable')) {
    return '2 度宣言した変数は、どちらのことか分からない';
  }
  if (isQuery && !isExtra && has('duplicate-fragment')) {
    return '重複したフラグメントは、どちらのことか分からない';
  }
  if (group === 'impossible-fragment' && !isExtra && /\bon Lonely\b/.test(text)) {
    return '実装する型が 1 つもない interface は、書き足す途中かもしれない';
  }
  if (group === VALUE_CODES.join() && isExtra && has('duplicate-input-field')) {
    return '公式の実装は、重複したフィールドの最後の値だけを調べる';
  }
  if (isQuery && !isExtra && theirs.has(CODES.KnownDirectivesRule.join())) {
    return '宣言のないディレクティブは、フィールドを書き換えるかもしれない。Apollo の `@type` などは知っている';
  }
  const unknown = ['unknown-field', 'unknown-type', 'invalid-fragment-type'];
  if (group === 'conflicting-fields' && !isExtra && has(...unknown)) {
    return 'スキーマにない型やフィールドの中と、フィールドのない型の中は、同じ値の選択か分からない';
  }
  if (!isQuery && !isExtra && has('duplicate-type', 'duplicate-directive', 'duplicate-schema')) {
    return '重複した定義は、別のものとみなす。どれとも合わないときだけ誤りとする';
  }
  if (group === 'duplicate-interface' && isExtra && has('invalid-interface')) {
    return '公式の実装は、interface でないものを実装していれば、その重複を調べない';
  }
  if (!isQuery && /\b(type|interface|union|enum|input) (Int|Float|String|Boolean|ID)\b/.test(text)) {
    return '公式の実装は、初めからあるスカラーと同じ名前の型を、組み立てるときに捨てる';
  }
  if (group.includes('unknown-type') && !isQuery && !isExtra && !/^type Query\b/m.test(text)) {
    return 'Query の定義がなければ、スキーマの一部だけかもしれない';
  }
  if (!isQuery && !isExtra && theirs.has(CODES.KnownDirectivesRule.join())) {
    return '宣言のないディレクティブがあれば、フレームワークが宣言を足すかもしれない';
  }
  return null;
};

// 同じ種から、いつも同じ列を作る。
let seed = Number(process.argv[3] ?? 20261226);
const random = (limit) => {
  seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff;
  return Math.floor((seed / 0x80000000) * limit);
};
const tokensOf = (text) => {
  const lexer = new Lexer(new Source(text));
  const found = [];
  for (let token = lexer.advance(); token.kind !== '<EOF>'; token = lexer.advance()) {
    found.push(text.slice(token.start, token.end));
  }
  return found;
};
const sources = [SCHEMA, QUERY].map(tokensOf);
const definitions = [SCHEMA, QUERY].map((text) =>
  parse(text).definitions.map(({ loc }) => tokensOf(text.slice(loc.start, loc.end))),
);
const types = [...new Set(parse(SCHEMA).definitions.map(({ name }) => name?.value).filter((name) => /^[A-Z]/.test(name)))];
// フィールドを足し、定義の終わりに書く。
const members = [
  'self : Named !', 'range : Range !', 'inner : Bound !', 'bound : Bound = { inner : { } }', 'not : StringFilter = { like : "a" }',
  'name ( short : Boolean long : Int ! ) : String', 'old : Int ! @ deprecated', 'arg ( old : Int ! @ deprecated ) : Int',
  'id : ID ! @ deprecated', '__hidden : Int', 'filter : UserFilter = { name : { like : null } }', 'user : User',
].map(tokensOf);
const broken = (isQuery) => {
  const pieces = definitions[isQuery].map((piece) => [...piece]);
  const all = sources[isQuery];
  // クエリには、スキーマにだけある名前も混ぜる。
  const other = () => (isQuery && random(4) === 0 ? sources[0] : all);
  for (let turn = 0; turn <= random(3); turn++) {
    const piece = pieces[random(pieces.length)];
    const at = random(piece.length);
    const from = other();
    const start = random(from.length);
    const isName = (token) => /^[_A-Za-z]/.test(token);
    const names = from.filter(isName);
    [
      () => piece.splice(at, 1),
      () => piece.splice(at, 1 + random(4)),
      () => piece.splice(at, 0, ...from.slice(start, start + 1 + random(5))),
      () => (piece[at] = from[start]),
      () => isName(piece[at]) && (piece[at] = names[random(names.length)]),
      () => isName(piece[at]) && (piece[at] = names[random(names.length)]),
      () => isName(piece[at]) && (piece[at] = names[random(names.length)]),
      // 型を入れ替え、`!` を付け外しする。循環や、interface との食い違いができる。
      () => /^[A-Z]/.test(piece[at]) && piece.splice(at, 1, types[random(types.length)], ...(random(2) ? ['!'] : [])),
      () => piece[at] === '!' && piece.splice(at, 1),
      () => !isQuery && piece.at(-1) === '}' && piece.splice(-1, 0, ...members[random(members.length)]),
      () => !isQuery && piece[2] === 'implements' && piece.splice(3, 0, types[random(types.length)], '&'),
      () => piece[at] === '{' && !isQuery && at < 9 && piece.splice(at, 0, ...['@', 'once', '@', 'oneOf'].slice(random(2) * 2)),
      () => piece.splice(at, 0, ...piece.slice(at, at + 1 + random(8))),
      () => pieces.splice(random(pieces.length), random(6) ? 0 : 1),
      () => random(6) || pieces.push([...pieces[random(pieces.length)]]),
    ][random(15)]();
  }
  return pieces.map((piece) => piece.join(' ')).join('\n');
};

const schema = buildASTSchema(parse(SCHEMA));
const count = Number(process.argv[2] ?? 20000);
const cases = [];
for (const [isQuery, text] of [[0, SCHEMA], [1, QUERY]]) cases.push({ isQuery, text });
while (cases.length < count) {
  const isQuery = random(2);
  const text = broken(isQuery);
  try {
    const document = parse(text, { allowEmptySelectionSets: true });
    // スキーマの文書にはスキーマだけ、クエリの文書にはクエリだけを書く。
    if (document.definitions.every(({ kind }) => /^(Operation|Fragment)/.test(kind) === !!isQuery)) {
      cases.push({ isQuery, text });
    }
  } catch {
    // 構文の誤りは `syntax.mjs` が比べる。
  }
}
const run = spawnSync(`${root}target/release/examples/diagnose`, {
  input: JSON.stringify(
    cases.map(({ isQuery, text }) => (isQuery ? { 'a.graphql': text, 'schema.graphql': SCHEMA } : { 'a.graphql': text })),
  ),
  maxBuffer: 1 << 30,
});
if (run.status !== 0) throw new Error(String(run.stderr));
const answers = JSON.parse(run.stdout);

// 元と違う定義だけ。
const originals = new Set(definitions.flat().map((piece) => piece.join(' ')));
const changed = (text) => text.split('\n').filter((line) => !originals.has(line)).join('\n');

let different = 0;
let intended = 0;
const appeared = new Set();
let invalid = 0;
const shown = {};
const agreed = {};
cases.forEach(({ isQuery, text }, at) => {
  const theirs = official(text, isQuery ? schema : null);
  if (!theirs) return;
  for (const group of theirs.compared) appeared.add(group);
  if (theirs.found.size) invalid++;
  if (at < 2 && theirs.found.size) throw new Error(`元の文書に誤りがある: ${[...theirs.found]}`);
  const all = answers[at]['a.graphql'];
  const ours = new Set(all.map(([code]) => code));
  // 構文木の後の、こちらだけの構文の決まりはない。
  if (ours.has('syntax')) throw new Error(`構文の誤り: ${text}`);
  // 既定の値の誤りは、値の誤りとして知らせる。
  const codesOf = (group) => (group === 'default' ? VALUE_CODES : group.split(','));
  for (const group of theirs.compared) {
    const codes = codesOf(group);
    const isFound = theirs.found.has(group);
    const isOurs = codes.some((code) => ours.has(code));
    if (isFound) agreed[group] = (agreed[group] ?? 0) + (isOurs ? 1 : 0);
    if (isFound === isOurs) continue;
    // 1 つの `code` が、2 つの規則に当たることがある。
    const others = [...theirs.found].filter((other) => codesOf(other).some((code) => codes.includes(code)));
    if (isOurs && others.length) continue;
    if (isIntended(group, isOurs, theirs.found, ours, isQuery, text)) {
      intended++;
      continue;
    }
    different++;
    const kind = `${isOurs ? '誤りとしたが、正しい' : '見逃した'}: ${group}`;
    shown[kind] = (shown[kind] ?? 0) + 1;
    if (shown[kind] <= 2) {
      const own = all.filter(([code]) => codes.includes(code)).map(([code, start, end]) => `${code} \`${text.slice(start, end)}\``);
      console.log(`--- ${kind}\n${changed(text)}\n=> 公式: ${[...theirs.found]} / こちら: ${[...ours]}\n${own.join('\n')}`);
    }
  }
});
console.log('どちらも誤りとした数', agreed);
console.log('一度も現れなかった誤り', [...appeared].filter((group) => !agreed[group]));
console.log('食い違い', shown);
console.log(`${cases.length} 個のうち、誤りのあるもの ${invalid} 個、わざと変えた所 ${intended} 個、食い違い ${different} 個`);
process.exit(different ? 1 : 0);
