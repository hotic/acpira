import { execFileSync } from 'node:child_process';
import { resolve } from 'node:path';
import { hvigor, type HvigorPlugin } from '@ohos/hvigor';
import { hapTasks } from '@ohos/hvigor-ohos-plugin';

const sourceUnits: HvigorPlugin = {
  pluginId: 'acpira-source-units',
  apply(node) {
    const app = resolve(node.getNodePath(), '..');
    // The platform's variant compile tasks are lazy. Check once during project evaluation, before any task can compile.
    hvigor.nodesEvaluated(() => {
      execFileSync(process.execPath, [resolve(app, '../../scripts/check-source-units.mjs'), app], { stdio: 'inherit' });
    });
  },
};

export default { system: hapTasks, plugins: [sourceUnits] };
