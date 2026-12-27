// Builds the runtime component and its Node transpilation:
//
//   build/runtime.js        the playground's model.js and evaluate.js,
//                           concatenated before src/contract.js and
//                           src/runtime.js – one module, one scope, as
//                           the playground's own tests load them
//   build/dcb-runtime.wasm  the WebAssembly component (wit/runtime.wit)
//   build/node/             the component transpiled for Node, its store
//                           import mapped to hosts/node/memory-store.mjs
import { readFileSync, writeFileSync, mkdirSync, rmSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const at = (...parts) => join(root, ...parts);
const jco = (...args) => execFileSync(at('node_modules', '.bin', 'jco'), args, { stdio: 'inherit', cwd: root });

rmSync(at('build'), { recursive: true, force: true });
mkdirSync(at('build'), { recursive: true });

// The component's JavaScript engine is built without Unicode's tables:
// it refuses `\p{Lu}` in a regular expression. So a property the
// playground's names are matched by is spelled out here, as the ranges
// of the characters Node says have it.
function spellOutProperties(source) {
  return source.split('\n').map((line) => line.replace(/\\p\{\w+\}/g, (property, offset) => {
    const before = line.slice(0, offset);
    const inClass = before.lastIndexOf('[') > before.lastIndexOf(']');
    return inClass ? ranges(property) : `[${ranges(property)}]`;
  })).join('\n');
}

function ranges(property) {
  const has = new RegExp(property, 'u');
  const code = (point) => `\\u{${point.toString(16)}}`;
  let out = '';
  for (let point = 0, start = -1; point <= 0x110000; point++) {
    const inside = point < 0x110000 && has.test(String.fromCodePoint(point));
    if (inside && start < 0) start = point;
    if (!inside && start >= 0) {
      out += start === point - 1 ? code(start) : `${code(start)}-${code(point - 1)}`;
      start = -1;
    }
  }
  return out;
}

const sources = [
  'playground/app/model.js',
  'playground/app/evaluate.js',
  'src/contract.js',
  'src/runtime.js',
];
writeFileSync(at('build', 'runtime.js'),
  sources.map((file) => `// ---- ${file}\n${spellOutProperties(readFileSync(at(file), 'utf8'))}`).join('\n'));

jco('componentize', 'build/runtime.js', '--wit', 'wit/runtime.wit', '--world-name', 'runtime',
  '--disable', 'all', '-o', 'build/dcb-runtime.wasm');
jco('transpile', 'build/dcb-runtime.wasm', '-o', 'build/node', '--quiet',
  '--map', 'dcb:runtime/store@0.3.0=../../hosts/node/memory-store.mjs');
writeFileSync(at('build', 'node', 'package.json'), '{ "type": "module" }\n');
