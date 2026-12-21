import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { app, dialog } from 'electron';

const execute = promisify(execFile);

/** Optional command registration for users who installed the drag-and-drop DMG. */
export async function installMacCli(): Promise<void> {
  if (process.platform !== 'darwin' || !app.isPackaged) return;
  if (process.resourcesPath !== '/Applications/Astrea.app/Contents/Resources') {
    await dialog.showMessageBox({ type: 'info', message: 'Move AstreaAI to Applications first.', detail: 'Quit AstreaAI, copy it to /Applications, then open that copy and install the command-line tool.' });
    return;
  }
  const script = [
    'set -eu',
    'target=/Applications/Astrea.app/Contents/Resources/bin/astrea',
    'if [ ! -x "$target" ]; then target=/Applications/Astrea.app/Contents/Resources/bin/axiomcli; fi',
    'test -x "$target"',
    'for name in astreaai astrea axiomcli; do',
    '  link="/usr/local/bin/$name"',
    '  if [ -e "$link" ] || [ -L "$link" ]; then',
    '    if [ ! -L "$link" ]; then echo "Another $name is already installed at $link." >&2; exit 1; fi',
    '    case "$(readlink "$link" 2>/dev/null || true)" in',
    '      /Applications/Astrea.app/Contents/Resources/bin/astrea|/Applications/Astrea.app/Contents/Resources/bin/axiomcli|/Applications/Axiom.app/Contents/Resources/bin/axiomcli) ;;',
    '      *) echo "Another $name is already installed at $link." >&2; exit 1;;',
    '    esac',
    '  fi',
    'done',
    'mkdir -p /usr/local/bin',
    'ln -sfn "$target" /usr/local/bin/astreaai',
    'ln -sfn "$target" /usr/local/bin/astrea',
    'ln -sfn "$target" /usr/local/bin/axiomcli',
  ].join('\n');
  // AppleScript string escaping, followed by its standard native elevation prompt.
  const literal = '"' + script.replace(/\\/g, '\\\\').replace(/"/g, '\\"').replace(/\n/g, '\\n') + '"';
  try {
    await execute('/usr/bin/osascript', ['-e', `do shell script ${literal} with administrator privileges`]);
    await dialog.showMessageBox({ type: 'info', message: 'Command-line tool installed', detail: 'Open Terminal and run astreaai (or astrea).' });
  } catch {
    await dialog.showMessageBox({ type: 'error', message: 'Command-line tool installation did not complete.', detail: 'Authorize the installation when prompted. If /usr/local/bin/astreaai, /usr/local/bin/astrea, or /usr/local/bin/axiomcli belongs to another installation, relocate it first.' });
  }
}
