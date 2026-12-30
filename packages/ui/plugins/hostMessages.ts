import type { HostMsg } from '@acpira/shared/protocol';
import { pushShellToast } from '../desktop';
import { deliverPluginCalled, deliverPluginPost } from '../pluginSlots';
import { setPluginMentions, setPluginRows } from './pluginSurfaces';
import { receivePluginBackdrop, receivePluginTheme, setPluginsView } from './skin';

export type PluginHostMsg = Extract<
  HostMsg,
  { type: 'pluginTheme' | 'plugins' | 'pluginBackdrop' | 'pluginRows' | 'pluginMentions' | 'pluginCalled' | 'pluginPost' }
>;

// Stateless plugin host pushes: skin, registry view, workspace/mention surfaces, and iframe RPC/post traffic.
export function deliverPluginHostMsg(m: PluginHostMsg) {
  switch (m.type) {
    // The skin and its reveal (plugins/skin.ts); the plugins view, which in-chat plugin cards read their state from
    case 'pluginTheme': receivePluginTheme(m); break;
    // An action from the plugin page that failed (a dynamic check, a theme not in effect) says why
    case 'plugins':
      setPluginsView(m.view);
      if (m.error) pushShellToast({ type: 'toast', level: 'error', text: m.error });
      break;
    case 'pluginBackdrop': receivePluginBackdrop(m); break;
    case 'pluginRows': setPluginRows(m.groups); break;
    case 'pluginMentions': setPluginMentions(m.sources); break;
    case 'pluginCalled': deliverPluginCalled(m); break;
    case 'pluginPost': deliverPluginPost(m); break;
  }
}
