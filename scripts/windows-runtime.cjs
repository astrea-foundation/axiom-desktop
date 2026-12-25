const {existsSync, readFileSync} = require('node:fs');
const path = require('node:path');

// The DLLs that a Windows program loads at startup or on first use.
function imports(binary) {
  if (binary.length < 64 || binary.readUInt16LE(0) !== 0x5a4d) return [];
  const pe = binary.readUInt32LE(0x3c), header = pe + 24;
  const sections = binary.readUInt16LE(pe + 6), headerSize = binary.readUInt16LE(pe + 20);
  if (!headerSize) return [];
  const directories = header + (binary.readUInt16LE(header) === 0x20b ? 112 : 96);
  const offset = address => {
    for (let i = 0; i < sections; i++) {
      const section = header + headerSize + 40 * i + 8;
      const [size, start, rawSize, raw] = [0, 4, 8, 12].map(at => binary.readUInt32LE(section + at));
      if (address >= start && address < start + Math.max(size, rawSize)) return address - start + raw;
    }
    throw new Error('Invalid Windows import table');
  };
  const names = [];
  for (const [directory, entrySize, nameAt] of [[1, 20, 12], [13, 32, 4]]) {
    const table = binary.readUInt32LE(directories + 8 * directory);
    if (!table) continue;
    for (let entry = offset(table); binary.readUInt32LE(entry + nameAt); entry += entrySize) {
      const name = offset(binary.readUInt32LE(entry + nameAt));
      names.push(binary.toString('latin1', name, binary.indexOf(0, name)));
    }
  }
  return names;
}

// Windows does not include the Visual C++ runtime, but every build machine has it, so
// running a program there cannot show that it starts for a customer. Through 0.2.2 the
// AstreaAI verifier did not, and images and videos failed on new Windows installations.
module.exports = function assertWindowsRuntime(file) {
  const missing = imports(readFileSync(file)).filter(name =>
    /^(vcruntime|msvcp|concrt|vccorlib|vcomp)\d/i.test(name) && !existsSync(path.join(path.dirname(file), name)));
  if (missing.length) throw new Error(`${path.basename(file)} needs ${missing.join(', ')}, which Windows does not include: ${file}`);
};
