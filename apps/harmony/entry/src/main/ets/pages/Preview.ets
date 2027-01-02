import { i18n } from '@kit.LocalizationKit';
import { AppModel } from '../store/AppModel';
import { fixtureView } from '../store/Demo';
import { initL10n } from '../store/L10n';
import { ChatPage } from './ChatPage';
import { folds } from '../components/Rows';
import { PREVIEW_FIXTURE, PREVIEW_OPEN } from '../generated/Assets.generated';

// The Previewer cannot tap, so chat fixtures open here directly (scripts/preview.sh): the showcase above, a running
// turn waiting on a permission below. Not reached from the app's own pages.

function modelOn(fixture: string): AppModel {
  const model = new AppModel();
  model.demo();
  model.open(fixture);
  model.view = fixtureView(fixture);
  return model;
}

/** PREVIEW_FIXTURE=watch: one SSH chat across ownership states, followed by a regular mirror and a native lock. */
function watchScene(state: string): AppModel {
  const model = modelOn('readonly');
  const view = model.view;
  if (view === undefined) return model;
  if (state === 'mirror') {
    view.errorNote = { key: 'host.sessionElsewhere' };
    return model;
  }
  view.cwd = 'ssh://build-box/srv/app';
  view.remoteAuth = { agent: { id: view.agent, name: 'Claude Code' }, accounts: [] };
  if (state === 'lock') {
    view.status = 'error';
    return model;
  }
  view.runDevice = { name: 'MacBook', state: state };
  view.status = state === 'snapshot' || state === 'control' ? 'ready' : 'readonly';
  view.standbyCopy = state === 'snapshot' ? true : undefined;
  view.canTakeOver = state === 'snapshot' ? undefined : state !== 'disconnected';
  return model;
}

@Entry
@ComponentV2
struct Preview {
  @Local top: AppModel = new AppModel();
  @Local bottom: AppModel = new AppModel();
  @Local watchScenes: AppModel[] = [];

  aboutToAppear(): void {
    initL10n(i18n.System.getSystemLanguage());
    folds.all = PREVIEW_OPEN;
    if (PREVIEW_FIXTURE === 'watch') {
      this.watchScenes = ['live', 'snapshot', 'disconnected', 'control', 'mirror', 'lock'].map((state: string) => watchScene(state));
      return;
    }
    if (PREVIEW_FIXTURE === 'voice') {
      this.top = modelOn('showcase');
      this.bottom = modelOn('running');
      return;
    }
    this.top = modelOn(PREVIEW_FIXTURE.length > 0 ? PREVIEW_FIXTURE : 'showcase');
    this.bottom = modelOn('running');
  }

  build() {
    Column() {
      if (PREVIEW_FIXTURE === 'watch') {
        Row() {
          ForEach(this.watchScenes, (item: AppModel) => {
            ChatPage({ model: item }).layoutWeight(1)
          }, (item: AppModel, index: number) => index.toString())
        }
        .layoutWeight(1)
        .width('100%')
      } else if (PREVIEW_FIXTURE === 'voice') {
        ChatPage({ model: this.top, showBack: true, popup: 'voice.hold' }).layoutWeight(1)
      } else if (PREVIEW_FIXTURE.length > 0) {
        // One fixture at full height (`PREVIEW_FIXTURE=name scripts/build.sh`)
        ChatPage({ model: this.top, showBack: true }).layoutWeight(1)
      } else {
        ChatPage({ model: this.top, showBack: true }).height('35%')
        Divider().color($r('app.color.line_strong'))
        ChatPage({ model: this.bottom, showBack: true }).layoutWeight(1)
      }
    }
    .height('100%')
    .width('100%')
  }
}
