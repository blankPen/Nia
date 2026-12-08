// 比较两个 npm 包目录的内容：内容一样就退出 0，有差别就退出 1 并说明差在哪。
//
// 发布时用：我们要发的包（本地 pack 出来的）和 npm 上最新那个的目录，
// 内容完全一样就不用再发一个新版本——版本号照旧跟着 app 走，但 npm 上
// 不必多一个内容相同的版本。
//
// package.json 只看版本号以外的东西：版本号本来就该不一样（新的那个号更大）。
//
//   node scripts/compare-packages.mjs <dirA> <dirB>
import { createHash } from "node:crypto";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative, sep } from "node:path";

const [, , dirA, dirB] = process.argv;
if (!dirA || !dirB) {
  console.error("用法: node scripts/compare-packages.mjs <dirA> <dirB>");
  process.exit(2);
}

function files(dir) {
  const out = [];
  const walk = (path) => {
    for (const entry of readdirSync(path)) {
      const full = join(path, entry);
      if (statSync(full).isDirectory()) walk(full);
      else out.push(relative(dir, full).split(sep).join("/"));
    }
  };
  walk(dir);
  return out.sort();
}

function digest(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

// package.json：去掉版本号再比，键的顺序也算不一样
function canonical(value) {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === "object") {
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .map((k) => [k, canonical(value[k])]),
    );
  }
  return value;
}

function manifest(dir) {
  const raw = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  delete raw.version;
  return JSON.stringify(canonical(raw));
}

const a = files(dirA);
const b = files(dirB);
const onlyA = a.filter((f) => !b.includes(f));
const onlyB = b.filter((f) => !a.includes(f));
if (onlyA.length || onlyB.length) {
  if (onlyA.length) console.error(`只在 ${dirA} 里：${onlyA.join(", ")}`);
  if (onlyB.length) console.error(`只在 ${dirB} 里：${onlyB.join(", ")}`);
  process.exit(1);
}

const changed = [];
for (const f of a) {
  if (f === "package.json") {
    if (manifest(dirA) !== manifest(dirB)) changed.push("package.json（版本号以外的部分）");
    continue;
  }
  if (digest(join(dirA, f)) !== digest(join(dirB, f))) changed.push(f);
}
if (changed.length) {
  console.error(`内容不同：${changed.join(", ")}`);
  process.exit(1);
}
