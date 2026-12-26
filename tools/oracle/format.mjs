// 整形の結果を、Prettier と比べる。
//
//   npm install --ignore-scripts --prefix <作業用のディレクトリ> prettier
//   cargo build --release --example format
//   node tools/oracle/format.mjs <作業用のディレクトリ> <ファイルかディレクトリ>...
//
// 書き出すのは、違いのある行と、整形を繰り返すと変わるもの。Prettier はリポジトリに入れない。

import { execFileSync } from "node:child_process";
import { globSync, readFileSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";

const [tools, ...targets] = process.argv.slice(2);
const require = createRequire(join(resolve(tools), "package.json"));
const { format } = require("prettier");

const files = targets.flatMap((target) =>
  statSync(target).isFile()
    ? [target]
    : globSync("**/*.{graphql,gql,graphqls}", {
        cwd: target,
        exclude: (name) => name === "node_modules" || name === "vendor",
      }).map((name) => join(target, name)),
);
const sources = files.map((file) => readFileSync(file, "utf8"));
const run = (documents) =>
  JSON.parse(
    execFileSync("target/release/examples/format", {
      input: JSON.stringify(documents),
      maxBuffer: 2 ** 30,
    }),
  );
const ours = run(sources);
const again = run(ours.map((text) => text ?? ""));

let same = 0;
let refused = 0;
let different = 0;
for (const [at, source] of sources.entries()) {
  let theirs;
  try {
    theirs = await format(source, { parser: "graphql", endOfLine: "auto" });
  } catch (error) {
    if (!error.cause) throw error;
    theirs = null;
  }
  if (ours[at] !== null && again[at] !== ours[at]) {
    console.log(`${files[at]}: 2 度目の整形で変わる`);
  }
  if (theirs === ours[at]) {
    same += 1;
    refused += theirs === null;
    continue;
  }
  different += 1;
  if (theirs === null || ours[at] === null) {
    console.log(`${files[at]}: ${theirs === null ? "Prettier" : "こちら"}だけが整形しない`);
    continue;
  }
  const [left, right] = [theirs.split("\n"), ours[at].split("\n")];
  const first = left.findIndex((line, n) => line !== right[n]);
  console.log(`${files[at]}:${first + 1}`);
  console.log(`  Prettier: ${JSON.stringify(left.slice(first, first + 3))}`);
  console.log(`  こちら:   ${JSON.stringify(right.slice(first, first + 3))}`);
}
console.log(`${files.length} 個のうち ${same} 個が同じ（${refused} 個は、どちらも整形しない）、${different} 個が違う`);
