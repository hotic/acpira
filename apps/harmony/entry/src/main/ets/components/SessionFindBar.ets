import { SessionFindOptions, SessionSummary } from '../wire/Wire';
import { GLASS_BAR, GLASS_PILL } from '../design/Glass';
import { Cmp, ListMetrics, Metrics, Type } from '../design/Tokens';
import { AppModel } from '../store/AppModel';
import { t } from '../store/L10n';
import { Lucide } from './Glyphs';
import { GlassButton } from './Chrome';

const STAGGER_MS: number = 40;
const MATCH_MODES: string[] = ['case', 'word', 'regex'];

class SideField implements AttributeModifier<RowAttribute> {
  applyNormalAttribute(instance: RowAttribute): void {
    instance.backgroundColor($r('app.color.bg2'));
  }
}

const SIDE_FIELD: SideField = new SideField();

/** apps/ios SessionFindBar.swift. Only the choices expand away from the field; the tag strip stays on one line. */
@ComponentV2
export struct SessionFindBar {
  @Require @Param model: AppModel;
  @Require @Param filters: SessionFindOptions;
  @Param query: string = '';
  @Param advanced: boolean = false;
  @Param sidebar: boolean = false;
  @Event onTyped: (value: string) => void = () => {};
  @Event onChoice: (filters: SessionFindOptions) => void = () => {};
  @Event onClose: () => void = () => {};
  @Event onNew: () => void = () => {};
  @Local presented: boolean = false;
  @Local expanded: string = '';
  private field: TextInputController = new TextInputController();
  private scroll: Scroller = new Scroller();

  aboutToAppear(): void {
    this.presented = this.query.length > 0 || this.groups.some((key: string) => this.selectedId(key) !== undefined);
  }

  @Monitor('advanced')
  resetPanel(): void {
    this.expanded = '';
  }

  @Computed
  get groups(): string[] {
    if (!this.advanced) return ['scope', 'agent'];
    return ['scope', 'content', 'agent', 'match'].concat(MATCH_MODES.filter((key: string) => this.selectedId(key) !== undefined));
  }

  selectedId(key: string): string | undefined {
    switch (key) {
      case 'scope': return this.filters.folders?.[0];
      case 'agent': return this.filters.agent;
      case 'content': return this.filters.source;
      case 'case': return this.filters.matchCase ? key : undefined;
      case 'word': return this.filters.wholeWord ? key : undefined;
      case 'regex': return this.filters.regex ? key : undefined;
      default: return undefined;
    }
  }

  label(key: string, id: string | undefined): string {
    if (id === undefined) return t('session.find.' + key);
    if (id === '') return t('common.all');
    if (key === 'scope') return this.model.lists.projectTitle(id);
    if (key === 'agent') return this.model.agentName(id);
    return t(id === 'reply' ? 'context.node.reply' : 'session.find.' + id);
  }

  nameOf(key: string): string {
    const id = this.selectedId(key);
    const name = this.label(key, id);
    return id === undefined ? name : t('session.find.remove', new Map<string, string>([['name', name]]));
  }

  @Computed
  get choices(): string[] {
    switch (this.expanded) {
      case 'scope': return [''].concat(this.model.lists.projects());
      case 'content': return ['', 'user', 'reply', 'tool'];
      case 'agent': return [''].concat(Array.from(new Set<string>(this.model.sortedSummaries.map((s: SessionSummary) => s.agent))));
      case 'match': return this.model.live ? MATCH_MODES : ['case', 'word'];
      default: return [];
    }
  }

  optionKey(id: string): string {
    return this.expanded === 'match' ? id : this.expanded;
  }

  isOn(id: string): boolean {
    return (this.selectedId(this.optionKey(id)) ?? '') === id;
  }

  choose(key: string, value?: string): void {
    const f = this.filters;
    const next: SessionFindOptions = {
      folders: f.folders, agent: f.agent, source: f.source, matchCase: f.matchCase, wholeWord: f.wholeWord, regex: f.regex
    };
    switch (key) {
      case 'scope': next.folders = value === undefined ? undefined : this.model.lists.projectFolders(value); break;
      case 'agent': next.agent = value; break;
      case 'content': next.source = value; break;
      case 'case': next.matchCase = value === undefined ? undefined : true; break;
      case 'word': next.wholeWord = value === undefined ? undefined : true; break;
      case 'regex': next.regex = value === undefined ? undefined : true; break;
    }
    this.onChoice(next);
    if (this.expanded !== 'match') this.expanded = '';
  }

  toggle(key: string): void {
    if (this.selectedId(key) !== undefined) {
      this.choose(key);
    } else {
      this.expanded = this.expanded === key ? '' : key;
    }
  }

  close(): void {
    this.field.stopEditing();
    this.expanded = '';
    this.presented = false;
    this.onClose();
  }

  @Builder
  chip(key: string, index: number) {
    Stack() {
      Row() {
        Row({ space: Metrics.s1 }) {
          Text(this.label(key, this.selectedId(key)))
            .fontSize(Type.text3)
            .fontColor($r('app.color.fg1'))
            .maxLines(1)
            .constraintSize({ maxWidth: Cmp.gooPanelW })
            .textOverflow({ overflow: TextOverflow.Ellipsis })
            .ellipsisMode(EllipsisMode.CENTER)
          Lucide({
            name: this.selectedId(key) === undefined ? 'chevronDown' : 'x',
            extent: ListMetrics.chevron, tint: $r('app.color.fg2')
          })
            .rotate({ angle: this.selectedId(key) === undefined && (this.expanded === key) === this.sidebar ? 180 : 0 })
            .animation({ duration: this.model.motion ? ListMetrics.motionMs : 0 })
        }
        .height(Cmp.ctlSm)
        .padding({ left: this.groups.length > 4 ? Metrics.s2 : Cmp.gooPadX, right: this.groups.length > 4 ? Metrics.s2 : Cmp.gooPadX })
        .borderRadius(Cmp.ctlSm / 2)
        .backgroundColor(this.expanded === key || this.selectedId(key) !== undefined ? $r('app.color.active') : Color.Transparent)
        .animation({ duration: this.model.motion ? ListMetrics.motionMs : 0, curve: Curve.Friction })
      }
      .borderRadius(Cmp.ctlSm / 2)
      .attributeModifier(GLASS_PILL)
    }
    .height(ListMetrics.footCtl)
    .id('list.find.' + key)
    .accessibilityText(this.nameOf(key))
    .accessibilitySelected(this.expanded === key || this.selectedId(key) !== undefined)
    .onClick(() => this.toggle(key))
    .transition(TransitionEffect.scale({ x: Cmp.gooSeed, y: Cmp.gooSeed }).combine(TransitionEffect.OPACITY)
      .animation({ duration: this.model.motion ? ListMetrics.motionMs : 0,
        delay: this.model.motion && index < 4 ? index * STAGGER_MS : 0, curve: Curve.Friction }))
  }

  @Builder
  strip() {
    Scroll(this.scroll) {
      Row({ space: Metrics.s2 }) {
        ForEach(this.groups, (key: string, index: number) => {
          this.chip(key, index)
        }, (key: string) => key)
      }
      .padding({ left: Metrics.s2, right: Metrics.s2 })
      .onAreaChange((old: Area, next: Area) => {
        if (Number(next.width) > Number(old.width) && this.groups.length > 4) this.scroll.scrollEdge(Edge.End);
      })
    }
    .scrollable(ScrollDirection.Horizontal)
    .scrollBar(BarState.Off)
    .align(Alignment.Start)
    .width('100%')
    .height(ListMetrics.footCtl)
  }

  @Builder
  options() {
    Row() {
      Scroll() {
        Row({ space: Metrics.s1 }) {
          ForEach(this.choices, (id: string) => {
            Stack() {
              Text(this.label(this.expanded, id))
                .fontSize(Type.text3)
                .fontColor(this.isOn(id) ? $r('app.color.fg_strong') : $r('app.color.fg2'))
                .maxLines(1)
                .padding({ left: Metrics.s3, right: Metrics.s3 })
                .height(Cmp.rowDense)
                .borderRadius(Cmp.rowDense / 2)
                .backgroundColor(this.isOn(id) ? $r('app.color.active') : Color.Transparent)
                .animation({ duration: this.model.motion ? ListMetrics.motionMs : 0, curve: Curve.Friction })
            }
            .constraintSize({ minWidth: ListMetrics.footCtl })
            .height(ListMetrics.footCtl)
            .id('list.find.option.' + (id || 'all'))
            .accessibilitySelected(this.isOn(id))
            .onClick(() => this.choose(this.optionKey(id), this.isOn(id) || id === '' ? undefined : id))
          }, (id: string) => this.expanded + ':' + id)
        }
        .padding({ left: Metrics.s2, right: Metrics.s2 })
      }
      .scrollable(ScrollDirection.Horizontal)
      .scrollBar(BarState.Off)
      .height(ListMetrics.footCtl)
      .borderRadius(ListMetrics.footCtl / 2)
      .clip(true)
      .attributeModifier(GLASS_BAR)
    }
    .width('100%')
    .justifyContent(this.expanded === 'scope' ? FlexAlign.Start : this.expanded === 'match' ? FlexAlign.End : FlexAlign.Center)
    .padding({ left: Metrics.s2, right: Metrics.s2, top: Metrics.s1, bottom: Metrics.s1 })
    .transition(TransitionEffect.translate({ y: this.sidebar ? -Metrics.s3 : Metrics.s3 })
      .combine(TransitionEffect.OPACITY).animation({ duration: this.model.motion ? ListMetrics.motionMs : 0, curve: Curve.Friction }))
  }

  @Builder
  fieldRow() {
    Row({ space: Metrics.gap }) {
      Row({ space: Metrics.s3 }) {
        Lucide({ name: 'search', tint: this.sidebar ? $r('app.color.fg3') : $r('app.color.fg1'), extent: this.sidebar ? Metrics.icon : Metrics.iconCtl })
        TextInput({ placeholder: t('session.find.placeholder'), text: this.query, controller: this.field })
          .id('list.search')
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg1'))
          .placeholderColor($r('app.color.fg3'))
          .placeholderFont({ size: Type.text1 })
          .backgroundColor(Color.Transparent)
          .padding(0)
          .cancelButton({ style: CancelButtonStyle.INPUT })
          .enterKeyType(EnterKeyType.Search)
          .layoutWeight(1)
          .height('100%')
          .onEditChange((editing: boolean) => { if (editing) this.presented = true; })
          .onChange((v: string) => this.onTyped(v))
      }
      .layoutWeight(1)
      .padding({ left: Metrics.pad, right: Metrics.pad })
      .height(this.sidebar ? Metrics.ctl : Metrics.barCtl)
      .borderRadius(this.sidebar ? Metrics.ctl / 2 : Metrics.barCtl / 2)
      .attributeModifier(this.sidebar ? SIDE_FIELD : GLASS_BAR)
      if (this.presented) {
        GlassButton({ icon: 'x', tag: 'list.search.cancel', onTap: () => this.close() })
          .accessibilityText(t('mobile.cancel'))
      } else if (!this.sidebar) {
        GlassButton({ icon: 'squarePen', tag: 'list.new', onTap: () => this.onNew() })
          .accessibilityText(t('session.new'))
      }
    }
    .padding({ left: Metrics.pad, right: Metrics.pad, top: this.sidebar ? 0 : Metrics.s2, bottom: Metrics.s2 })
    .width('100%')
  }

  build() {
    Column() {
      if (this.sidebar) this.fieldRow()
      if (this.presented) {
        if (this.sidebar) this.strip()
        if (this.expanded.length > 0) this.options()
        if (!this.sidebar) this.strip()
      }
      if (!this.sidebar) this.fieldRow()
    }
    .backgroundColor(this.presented || this.sidebar ? $r('app.color.bg0') : Color.Transparent)
    .width('100%')
  }
}
