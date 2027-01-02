import { emitter } from '@kit.BasicServicesKit';
import { SESSION_LINK_EVENT } from '../logic/SessionLinks';
import { ListMetrics, Metrics } from '../design/Tokens';
import { AppModel, Connection } from '../store/AppModel';
import { FileLink } from '../logic/FileLinks';
import { FilePage } from './FilePage';
import { WebviewMsg } from '../wire/EngineClient';
import { t } from '../store/L10n';
import { SessionList } from './SessionList';
import { ChatPage } from './ChatPage';
import { NewArgs, NewSession } from './NewSession';
import { AgentSettingsPage, ComingPage, DeveloperPage, SettingsPage, SettingsRoutes, StepsPage } from './Settings';
import {
  AboutSettingsPage, AgentsSettingsPage, AppearanceSettingsPage, ConnectionsSettingsPage, GeneralSettingsPage
} from './SettingsPages';
import { EditProjectPage } from './EditProject';
import { UsagePage } from './Usage';
import { WelcomeFlow } from './Welcome';
import { ChatBarActions, Lead } from '../components/ChatBar';
import { ToastLayer, toastHitTest } from '../components/Chrome';
import { VoiceFlightLayer } from '../components/composer/VoiceFlightLayer';
import { ComputerPage, ComputersPage, covers, PairConnect } from './Pairing';
import { PairSheet } from './PairSheet';
import { webPage, WebPageState, WebPageView } from '../components/WebPage';
import { openOutside } from '../components/Copy';

// The app's frame (apps/ios RootView.swift, apps/android ui/Root.kt): the list, and the chat, a new session or settings pushed
// over it on a phone. A window at least splitMinW wide (tablets, foldables open, 2in1) keeps the list as a sidebar
// beside the detail column, which Navigation's Auto mode does at the same width; the sidebar hides from its bar and
// comes back from the detail root's leading button. The toast rides over every page, and the first run over all of it
// while the app follows no engine.

/** A page on the stack: its name says which, these say what it shows */
class Route {
  /** The detail column's first page beside the sidebar: it leads with the sidebar's button instead of back */
  root: boolean = false;
  /** An agent's settings, or a coming page's title key */
  id: string = '';
  agent: string | undefined = undefined;
  cwd: string | undefined = undefined;
}

@ComponentV2
export struct Root {
  @Require @Param model: AppModel;
  /** The first run over everything, until it finishes */
  @Param welcome: boolean = false;
  @Local wide: boolean = false;
  /** The sidebar hidden from its bar, the detail column taking the window */
  @Local hidden: boolean = false;
  @Local welcoming: boolean = false;
  private stack: NavPathStack = new NavPathStack();
  private sessionLink: string = '';
  /** The in-app browser's page (components/WebPage.ets), pushed when a reply's web link asks for it */
  @Local web: WebPageState = webPage;

  aboutToAppear(): void {
    this.welcoming = this.welcome;
    emitter.on(SESSION_LINK_EVENT, (event: emitter.EventData) => {
      this.sessionLink = (event.data?.['link'] as string | undefined) ?? '';
      this.followLink();
    });
    this.sessionLink = (AppStorage.get<Record<string, Object>>('launch')?.['sessionLink'] as string | undefined) ?? '';
    this.followLink();
  }

  aboutToDisappear(): void {
    emitter.off(SESSION_LINK_EVENT);
  }

  @Monitor('model.synced', 'model.summaries')
  followLink(): void {
    if (!this.sessionLink || (!this.model.synced && (this.model.live || this.model.summaries.length === 0))) return;
    const url = this.sessionLink;
    this.sessionLink = '';
    if (this.model.branches.openLink(url) && this.model.openId !== undefined) {
      const names = this.stack.getAllPathName();
      if (names.includes('chat')) this.stack.popToName('chat');
      else this.showRoot('chat', new Route());
    }
  }

  @Monitor('welcome')
  onWelcome(): void {
    this.welcoming = this.welcome;
  }

  @Monitor('web.open')
  onWeb(): void {
    if (this.web.open) {
      this.push('web', '');
    }
  }

  closeWeb(): void {
    this.web.open = false;
    this.stack.pop();
  }

  /** "Continue in a new session" (the alert card): the new session page preset to this agent and project */
  @Monitor('model.newSessionAsked')
  onNewSessionAsked(): void {
    const view = this.model.view;
    const cwd = view === undefined || this.model.isChat(view.cwd) ? undefined : this.model.lists.projectOf(view.cwd);
    this.newSession(view?.agent, cwd);
  }

  /**
   * A session the model opened by itself (a first prompt's) comes up as the chat: over the list on a phone, in place of
   * the new session page the detail column of a wide window starts on
   */
  @Monitor('model.openId')
  onOpened(): void {
    if (this.model.openId === undefined) {
      return;
    }
    const names = this.stack.getAllPathName();
    if (names.length === 0) {
      this.stack.pushPath({ name: 'chat', param: this.route(this.wide) });
    } else {
      this.toStarted();
    }
  }

  /**
   * The new session page gives way to the chat of the session it started. On a phone it may sit over a chat: that page
   * shows the new session then (the chat page follows the model's view), so two frames never share one view
   */
  toStarted(): void {
    const names = this.stack.getAllPathName();
    if (names.length === 0 || names[names.length - 1] !== 'new') {
      return;
    }
    if (names.length > 1 && names[names.length - 2] === 'chat') {
      this.stack.pop(false);
    } else {
      this.stack.replacePath({ name: 'chat', param: this.topRoute() }, false);
    }
  }

  /** The connect frame covers the list: a paired-remote build with no computer, its lists not in yet, or its wire failed */
  covering(): boolean {
    return this.model.pairing !== undefined && covers(this.model.pairing, this.model);
  }

  route(root: boolean): Route {
    const r = new Route();
    r.root = root;
    return r;
  }

  /** The top page's route, so a page replacing it keeps its place */
  topRoute(): Route {
    if (this.stack.size() === 0) {
      return this.route(this.wide);
    }
    const r = this.stack.getParamByIndex(this.stack.size() - 1) as Route | undefined;
    return this.route(r?.root ?? false);
  }

  /** A page picked from the list: pushed over it on a phone, the detail column's new root beside the sidebar */
  showRoot(name: string, route: Route): void {
    if (this.wide) {
      route.root = true;
      this.stack.clear(false);
      this.stack.pushPath({ name: name, param: route }, false);
    } else {
      this.stack.pushPath({ name: name, param: route });
    }
  }

  open(id: string): void {
    this.model.open(id);
    this.showRoot('chat', new Route());
  }

  newSession(agent: string | undefined, cwd: string | undefined): void {
    // Beside the sidebar the page replaces the chat; on a phone it goes over it, and back finds the chat as it was
    if (this.wide) {
      this.model.close();
    }
    const r = new Route();
    r.agent = agent;
    r.cwd = cwd;
    this.showRoot('new', r);
  }

  push(name: string, id: string): void {
    const r = new Route();
    r.id = id;
    this.stack.pushPath({ name: name, param: r });
  }

  back(): void {
    const names = this.stack.getAllPathName();
    if (names.length > 0 && names[names.length - 1] === 'chat') {
      this.model.close();
    }
    if (this.wide && names.length <= 1) {
      // The detail column never stands empty: back at its root starts a new session
      this.stack.clear(false);
      this.stack.pushPath({ name: 'new', param: this.route(true) }, false);
      return;
    }
    this.stack.pop();
  }

  lead(route: Route): Lead {
    if (route.root && this.wide) {
      return this.hidden ? Lead.Sidebar : Lead.None;
    }
    return Lead.Back;
  }

  chatActions(route: Route): ChatBarActions {
    const a = new ChatBarActions();
    a.lead = this.lead(route);
    a.back = () => this.back();
    a.showSidebar = () => {
      this.hidden = false;
    };
    a.newSession = (agent: string, cwd: string | undefined) => this.newSession(agent.length > 0 ? agent : undefined, cwd);
    a.openFile = (file: FileLink) => {
      const view = this.model.view;
      if (view === undefined || this.model.chat.file.target !== undefined || file.isKnownDirectory(view.cwd)) return;
      const ready = this.model.connection === Connection.Live && (this.model.computer === undefined || this.model.synced);
      this.model.chat.file.open(file, view.id, ready ? (request: WebviewMsg) => this.model.post(request) : undefined);
      this.push('file', '');
    };
    a.settings = () => this.push('settings', '');
    a.coming = (title: string) => this.push('coming', title);
    return a;
  }

  settingsRoutes(): SettingsRoutes {
    const r = new SettingsRoutes();
    r.general = () => this.push('settings.general', '');
    r.appearance = () => this.push('settings.appearance', '');
    r.agents = () => this.push('settings.agents', '');
    r.connections = () => this.push('settings.connections', '');
    r.about = () => this.push('settings.about', '');
    r.agent = (id: string) => this.push('agent', id);
    r.developer = () => this.push('developer', '');
    r.steps = () => this.push('steps', '');
    r.usage = () => this.push('usage', '');
    r.coming = (title: string) => this.push('coming', title);
    r.computer = (id: string) => this.push('computer', id);
    return r;
  }

  @Builder
  page(name: string, param: Object) {
    if (name === 'chat') {
      NavDestination() {
        ChatPage({ model: this.model, showBack: !this.wide, actions: this.chatActions(param as Route), onBack: () => this.back() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.bg0'))
      .onBackPressed(() => {
        this.back();
        return true;
      })
    } else if (name === 'new') {
      NavDestination() {
        NewSession({
          model: this.model,
          args: this.newArgs(param as Route),
          lead: this.lead(param as Route),
          onBack: () => this.back(),
          onSidebar: () => {
            this.hidden = false;
          },
          onStart: (agent: string, cwd: string | undefined, text: string) => {
            this.model.startIn(agent, cwd, text);
            this.toStarted();
          }
        })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.bg0'))
      // Beside the sidebar it may be the detail column's root, which never pops to an empty pane
      .onBackPressed(() => {
        this.back();
        return true;
      })
    } else if (name === 'settings') {
      NavDestination() {
        SettingsPage({ model: this.model, routes: this.settingsRoutes(), onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'settings.general') {
      NavDestination() {
        GeneralSettingsPage({ model: this.model, onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'settings.appearance') {
      NavDestination() {
        AppearanceSettingsPage({ model: this.model, routes: this.settingsRoutes(), onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'settings.agents') {
      NavDestination() {
        AgentsSettingsPage({ model: this.model, routes: this.settingsRoutes(), onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'settings.connections') {
      NavDestination() {
        ConnectionsSettingsPage({ model: this.model, routes: this.settingsRoutes(), onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'settings.about') {
      NavDestination() {
        AboutSettingsPage({ routes: this.settingsRoutes(), onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'agent') {
      NavDestination() {
        AgentSettingsPage({ model: this.model, agentId: (param as Route).id, routes: this.settingsRoutes(), onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'developer') {
      NavDestination() {
        DeveloperPage({ onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'steps') {
      NavDestination() {
        StepsPage({ onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'usage') {
      NavDestination() {
        UsagePage({ model: this.model, onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'editProject') {
      NavDestination() {
        EditProjectPage({ model: this.model, cwd: (param as Route).id, onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'computers' && this.model.pairing !== undefined) {
      NavDestination() {
        ComputersPage({
          pairing: this.model.pairing,
          onBack: () => this.stack.pop(),
          onOpen: (id: string) => this.push('computer', id)
        })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'computer' && this.model.pairing !== undefined) {
      NavDestination() {
        ComputerPage({ pairing: this.model.pairing, computerId: (param as Route).id, onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.form_page'))
    } else if (name === 'file') {
      NavDestination() {
        FilePage({ file: this.model.chat.file, onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.bg0'))
    } else if (name === 'web') {
      NavDestination() {
        WebPageView({
          url: this.web.url,
          onClose: () => this.closeWeb(),
          onOutside: (url: string) => openOutside(this.getUIContext(), url)
        })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.bg0'))
      .onBackPressed(() => {
        this.closeWeb();
        return true;
      })
    } else if (name === 'coming') {
      NavDestination() {
        ComingPage({ title: t((param as Route).id), onBack: () => this.stack.pop() })
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.bg0'))
    }
  }

  @Builder
  pairSheet() {
    if (this.model.pairing !== undefined) {
      PairSheet({
        pairing: this.model.pairing, onClose: () => {
          if (this.model.pairing !== undefined) {
            this.model.pairing.addOpen = false;
          }
        }
      })
    }
  }

  newArgs(route: Route): NewArgs {
    const a = new NewArgs();
    a.agent = route.agent;
    a.cwd = route.cwd;
    return a;
  }

  build() {
    Stack({ alignContent: Alignment.Top }) {
      // A language or text size pick rebuilds every page in the new table / type scale (apps/ios the root's `.id`)
      ForEach([`${this.model.language}|${this.model.textSize}`], (look: string) => {
        Navigation(this.stack) {
          // No computer paired, its lists not in yet, or its wire failed: the connect frame in the list's place
          if (this.covering() && this.model.pairing !== undefined) {
            PairConnect({ pairing: this.model.pairing, onComputers: () => this.push('computers', '') })
          } else {
            SessionList({
              model: this.model,
              sidebar: this.wide,
              openId: this.wide ? this.model.openId : undefined,
              onOpen: (id: string) => this.open(id),
              onNew: (cwd: string | undefined) => this.newSession(undefined, cwd),
              onEditProject: (cwd: string) => this.push('editProject', cwd),
              onSettings: () => this.push('settings', ''),
              onComputers: () => this.push('computers', ''),
              onHide: () => {
                this.hidden = true;
              }
            })
          }
        }
        // The connect frame takes the whole window, never the sidebar's width (docs/dev/ios.md first run)
        .mode(this.covering() ? NavigationMode.Stack : NavigationMode.Auto)
        .navBarWidth(Metrics.sidebarW)
        .minContentWidth(Metrics.splitMinW - Metrics.sidebarW)
        .hideNavBar(this.wide && this.hidden)
        .hideTitleBar(true)
        .hideToolBar(true)
        .hideBackButton(true)
        .navDestination(this.page)
        .backgroundColor($r('app.color.bg0'))
        .onNavigationModeChange((mode: NavigationMode) => {
          this.wide = mode === NavigationMode.Split;
          if (this.wide) {
            // The detail column never stands empty beside the sidebar: its first page is a new session, or the page a
            // phone had pushed first, which then leads with the sidebar's button
            if (this.stack.size() === 0) {
              this.stack.pushPath({ name: 'new', param: this.route(true) }, false);
            } else {
              const first = this.stack.getParamByIndex(0) as Route | undefined;
              if (first !== undefined) {
                first.root = true;
              }
            }
          } else {
            // Folded to a phone: the detail column's bare new session gives way to the list
            const names = this.stack.getAllPathName();
            if (names.length === 1 && names[0] === 'new') {
              this.stack.clear(false);
            }
          }
        })
      }, (look: string) => look)
      ToastLayer({ model: this.model })
        // The component's own wrapper node is hit-testable by default (docs/dev/harmony.md)
        .hitTestBehavior(toastHitTest(this.model))
      VoiceFlightLayer()
        .hitTestBehavior(HitTestMode.None)
      // Adding a computer, from the connect frame, the computers page, settings or a pairing link; the first run pairs
      // in place instead
      Column()
        .width(0)
        .height(0)
        .bindSheet(this.model.pairing !== undefined && this.model.pairing.addOpen && !this.welcoming, this.pairSheet(), {
          // A wide window hangs a sheet off its host as a popup by default, and this host has no size: centred there
          preferType: SheetType.CENTER,
          height: SheetSize.LARGE,
          dragBar: false,
          showClose: false,
          onDisappear: () => {
            if (this.model.pairing !== undefined) {
              this.model.pairing.addOpen = false;
            }
          }
        })
      if (this.welcoming) {
        WelcomeFlow({
          model: this.model, link: this.model.pairing?.pendingLink ?? '', onDone: () => {
            this.welcoming = false;
            // A pairing link the flow took leaves the add sheet asked for (RootView.swift endWelcome)
            if (this.model.pairing !== undefined) {
              this.model.pairing.addOpen = false;
            }
          }
        })
          .transition(TransitionEffect.OPACITY.animation({ duration: this.model.motion ? ListMetrics.motionMs : 0 }))
      }
    }
    .width('100%')
    .height('100%')
  }
}
