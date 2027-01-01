import type { PanelScope, SettingKey, SettingsView } from '@acpira/shared/settings';
import { setActiveKeybindings } from '../keybindings';
import { syncImageRendering } from '../markdown/imageRendering';
import { panel, panelState } from '../panel/store';
import { setVoicePrefs, voiceState } from '../voice';

// The settings some modules keep a copy of outside React: the shortcuts, the tool panel, enlarged pictures, voice input.
// A whole view from the host lands here before the page's state takes it
export function syncSettings(incoming: SettingsView): SettingsView {
  setActiveKeybindings(incoming.keybindings);
  setVoicePrefs(incoming);
  syncImageRendering(incoming.imageRendering);
  panel.setModules({
    files: incoming.panelFiles !== false,
    terminal: incoming.panelTerminal !== false,
    browser: incoming.panelBrowser !== false,
  });
  if (incoming.panelScope) {
    panel.setScope(incoming.panelScope);
    return incoming;
  }
  return { ...incoming, panelScope: panelState().scope };
}

// One setting changed on this page, ahead of the host's answer
export function syncSetting(key: SettingKey, value: unknown) {
  if (key === 'panelScope') panel.setScope(value as PanelScope);
  if (key === 'panelFiles') panel.setModules({ files: value as boolean });
  if (key === 'panelTerminal') panel.setModules({ terminal: value as boolean });
  if (key === 'panelBrowser') panel.setModules({ browser: value as boolean });
  if (key === 'keybindings') setActiveKeybindings(value as SettingsView['keybindings']);
  if (key === 'imageRendering') syncImageRendering(value as SettingsView['imageRendering']);
  if (key.startsWith('voice')) setVoicePrefs({ ...voiceState().prefs, [key]: value });
}
