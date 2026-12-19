import { FileLink } from '../logic/FileLinks';
import { WebviewMsg } from '../wire/EngineClient';
import { HostMsg } from '../wire/Wire';
import { t } from './L10n';

function readError(error: string): string {
  switch (error) {
    case 'missing': return t('panel.error.missing');
    case 'outside': return t('panel.error.outside');
    case 'binary': return t('panel.error.binary');
    case 'tooLarge': return t('panel.error.tooLarge');
    default: return t('panel.error.other', new Map<string, string>([['error', error]]));
  }
}

/** One read-only page per chat stack. A closed page never accepts a late answer, even for the same path. */
@ObservedV2
export class ProjectFile {
  @Trace target: FileLink | undefined = undefined;
  @Trace text: string | undefined = undefined;
  @Trace error: string = '';
  private seq: number = 0;
  private timer: number = -1;

  open(file: FileLink, sessionId: string, post?: (request: WebviewMsg) => void): void {
    this.close();
    this.target = file;
    if (post === undefined) {
      this.error = t('mobile.engineNeeded');
      return;
    }
    this.timer = setTimeout(() => {
      this.timer = -1;
      this.error = t('panel.error.timeout');
    }, 20000);
    post({ type: 'projectFile', sessionId: sessionId, path: file.path, seq: ++this.seq });
  }

  receive(message: HostMsg): void {
    if (message.seq !== this.seq || this.timer === -1) return;
    clearTimeout(this.timer);
    this.timer = -1;
    if (message.text !== undefined) this.text = message.text;
    else this.error = readError(message.error ?? 'missing');
  }

  close(): void {
    clearTimeout(this.timer);
    this.timer = -1;
    this.target = undefined;
    this.text = undefined;
    this.error = '';
  }
}
