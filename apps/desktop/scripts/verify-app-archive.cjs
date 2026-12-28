const { getRawHeader } = require('@electron/asar');

// Inspect the finished archive. Builder collects production packages separately
// from the app files, so inspecting out/ alone misses duplicated dependencies.
const notice = /^(?:licen[cs]e|notice|copying|copyrightnotice|agpl|ofl)(?:-[\w-]+(?:\.\d+)*)?(?:\.(?:md|txt))?$/i;

module.exports = function verifyAppArchive(archive) {
  const { header } = getRawHeader(archive);
  let hasNotices = false;
  function visit(directory, prefix) {
    for (const [name, entry] of Object.entries(directory.files)) {
      const file = prefix + name;
      if (entry.files) {
        visit(entry, file + '/');
        continue;
      }
      const dependency = file.startsWith('node_modules/');
      if (name.endsWith('.map') || (dependency && !notice.test(name))) {
        throw new Error(`Unexpected file in app.asar: ${file}`);
      }
      if (dependency && entry.size) hasNotices = true;
    }
  }
  visit(header, '');
  if (!hasNotices) throw new Error('Missing dependency notices in app.asar');
};
