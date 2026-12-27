import { Branches } from '../store/Branches';
import { pasteboard } from '@kit.BasicServicesKit';
import { common } from '@kit.AbilityKit';
import { FileLink } from '../logic/FileLinks';
import { t } from '../store/L10n';
import { isWebPage, webPage } from './WebPage';

// The transcript's system actions: copy to the pasteboard (with the "Copied" toast the other apps show) and open a link
// in the browser.

export function copyText(ui: UIContext, text: string): void {
  try {
    pasteboard.getSystemPasteboard().setData(pasteboard.createData(pasteboard.MIMETYPE_TEXT_PLAIN, text)).then(() => {
      ui.getPromptAction().showToast({ message: t('code.copied') });
    }).catch(() => {});
  } catch (e) {
    // No pasteboard (the Previewer): nothing to confirm
  }
}

/** Non-file Markdown links: a web page in the in-app browser, mail with the system */
export function openLink(ui: UIContext, url: string): void {
  if (isWebPage(url)) {
    webPage.show(url);
  } else if (/^mailto:/i.test(url)) {
    openOutside(ui, url);
  }
}

/** The system browser, or the app that claims the link */
export function openOutside(ui: UIContext, url: string): void {
  try {
    (ui.getHostContext() as common.UIAbilityContext).openLink(url).catch(() => {});
  } catch (e) {
    // No ability (the Previewer)
  }
}

/** Only a chat owns a workspace and a draft. Non-chat prose keeps its system selection menu. */
export interface ProseFiles {
  branches: Branches;
  fork: (index: number, text: string) => void;
  cwd: () => string;
  open: (file: FileLink) => void;
  quote: (label: string) => void;
}
