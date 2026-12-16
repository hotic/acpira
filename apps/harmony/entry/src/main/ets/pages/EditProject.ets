import { FormMetrics, ListMetrics, Metrics, Type } from '../design/Tokens';
import { AppModel } from '../store/AppModel';
import { t } from '../store/L10n';
import { folderLabel, folderSubtitleWithHost, hostPath, remoteAlias } from '../store/SessionLogic';
import { Lead, LeadButton } from '../components/ChatBar';
import { openTextPrompt, PromptArgs } from '../components/Dialogs';
import { Lucide } from '../components/Glyphs';
import { MenuCard, MenuGap, MenuRow, menuOptions } from '../components/Menu';

// Edits a project's custom name, primary folder and further folders (apps/ios Sessions/EditProjectSheet.swift,
// apps/android ui/EditProjectScreen.kt, packages/ui chat/ProjectDialog.tsx). The first folder is primary (sessions
// run there as ACP `cwd`); agents receive the others as `additionalDirectories`. Nothing reaches the engine until Save.

@ComponentV2
export struct EditProjectPage {
  @Require @Param model: AppModel;
  @Param cwd: string = '';
  @Event onBack: () => void = () => {};
  @Local projectTitleText: string = '';
  @Local folders: string[] = [];
  @Local addMenu: boolean = false;

  aboutToAppear(): void {
    const meta = this.model.lists.projectMeta[this.cwd];
    this.projectTitleText = meta?.name ?? '';
    const extra = (meta?.extra ?? []).filter((f: string) => f.length > 0 && f !== this.cwd);
    this.folders = this.cwd.length > 0 ? [this.cwd].concat(extra) : extra;
  }

  primaryFolder(): string | undefined {
    return this.folders.length > 0 ? this.folders[0] : undefined;
  }

  otherFolders(): string[] {
    const taken = new Set<string>(this.folders);
    const out: string[] = [];
    const listed = this.model.lists.listedProjects();
    for (let i: number = 0; i < listed.length; i++) {
      const members = this.model.lists.projectFolders(listed[i]);
      for (let j: number = 0; j < members.length; j++) {
        const f = members[j];
        if (f.length > 0 && !taken.has(f)) {
          taken.add(f);
          out.push(f);
        }
      }
    }
    return out;
  }

  appendFolder(raw: string): void {
    const folder = raw.trim();
    if (folder.length === 0 || this.folders.includes(folder)) {
      return;
    }
    this.folders = this.folders.concat([folder]);
  }

  makePrimary(folder: string): void {
    this.folders = [folder].concat(this.folders.filter((f: string) => f !== folder));
  }

  removeFolder(folder: string): void {
    if (this.folders.length <= 1) {
      return;
    }
    this.folders = this.folders.filter((f: string) => f !== folder);
  }

  promptAddPath(): void {
    const args = new PromptArgs();
    args.title = t('mobile.projects.typePath');
    args.hint = t('mobile.projects.pathHint');
    args.placeholder = t('mobile.projects.path');
    args.save = t('mobile.add');
    args.onSave = (text: string) => this.appendFolder(text);
    openTextPrompt(this.getUIContext(), args);
  }

  save(): void {
    const primary = this.primaryFolder();
    if (primary === undefined) {
      return;
    }
    const trimmed = this.projectTitleText.trim();
    this.model.lists.editProject(this.cwd, primary, trimmed.length > 0 ? trimmed : undefined, this.folders.slice(1));
    this.onBack();
  }

  removeProject(): void {
    this.model.lists.removeProject(this.cwd);
    this.onBack();
  }

  folderDetail(folder: string): string {
    const alias = remoteAlias(folder);
    const path = hostPath(folder);
    return alias !== undefined ? `${alias} · ${path}` : path;
  }

  @Builder
  addFolderMenu() {
    MenuCard() {
      MenuRow({
        text: t('mobile.projects.add'),
        icon: 'folderPlus',
        tag: 'project.edit.typePath',
        onTap: () => {
          this.addMenu = false;
          this.promptAddPath();
        }
      })
      if (this.otherFolders().length > 0) {
        MenuGap()
        ForEach(this.otherFolders(), (candidate: string) => {
          MenuRow({
            text: folderLabel(candidate),
            subtitle: folderSubtitleWithHost(candidate),
            icon: remoteAlias(candidate) === undefined ? 'folder' : 'globe',
            tag: `project.edit.existing:${candidate}`,
            onTap: () => {
              this.addMenu = false;
              this.appendFolder(candidate);
            }
          })
        }, (candidate: string) => candidate)
      }
    }
  }

  @Builder
  folderItem(folder: string, index: number) {
    if (index > 0) {
      Divider()
        .color($r('app.color.line'))
        .margin({ left: Metrics.pad + Metrics.rowMark + Metrics.gap })
    }
    Row({ space: Metrics.gap }) {
      Lucide({ name: remoteAlias(folder) === undefined ? 'folder' : 'globe', tint: $r('app.color.fg3'), extent: Metrics.rowMark })
      Column({ space: ListMetrics.s0_5 }) {
        Text(folderLabel(folder))
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg1'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
        Text(this.folderDetail(folder))
          .fontSize(Type.text3)
          .fontColor($r('app.color.fg3'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
      }
      .alignItems(HorizontalAlign.Start)
      .layoutWeight(1)
      if (index === 0) {
        Text(t('session.project.primary'))
          .fontSize(Type.text3)
          .fontColor($r('app.color.fg3'))
          .maxLines(1)
      } else {
        Text(t('session.project.makePrimary'))
          .id(`project.edit.primary:${folder}`)
          .fontSize(Type.text3)
          .fontColor($r('app.color.fg2'))
          .maxLines(1)
          .padding({ left: Metrics.s2, right: Metrics.s2, top: Metrics.s1, bottom: Metrics.s1 })
          .borderRadius(Metrics.rMd)
          .onClick(() => this.makePrimary(folder))
      }
      if (this.folders.length > 1) {
        Stack() {
          Lucide({ name: 'x', tint: $r('app.color.fg3'), extent: Metrics.icon })
        }
        .id(`project.edit.remove:${folder}`)
        .width(Metrics.ctl)
        .height(Metrics.ctl)
        .accessibilityText(t('common.remove'))
        .onClick(() => this.removeFolder(folder))
      }
    }
    .id(`project.edit.folder:${folder}`)
    .width('100%')
    .constraintSize({ minHeight: FormMetrics.row })
    .padding({
      left: Metrics.pad,
      right: this.folders.length > 1 ? Metrics.s2 : Metrics.pad,
      top: Metrics.s2,
      bottom: Metrics.s2
    })
  }

  build() {
    Column() {
      Stack() {
        Text(t('session.project.editTitle'))
          .fontSize(Type.text1)
          .fontWeight(FontWeight.Bold)
          .fontColor($r('app.color.fg_strong'))
          .maxLines(1)
        Row() {
          LeadButton({ lead: Lead.Back, tag: 'project.edit.back', onBack: () => this.onBack() })
          Blank()
          Text(t('mobile.save'))
            .id('project.edit.save')
            .fontSize(Type.text1)
            .fontWeight(FontWeight.Medium)
            .fontColor(this.primaryFolder() !== undefined ? $r('app.color.fg_strong') : $r('app.color.fg3'))
            .padding({ left: Metrics.s2, right: Metrics.s2 })
            .height(Metrics.barCtl)
            .textAlign(TextAlign.Center)
            .onClick(() => this.save())
        }
        .width('100%')
        .padding({ left: Metrics.pad, right: Metrics.pad })
      }
      .height(Metrics.barCtl + Metrics.gap)
      .width('100%')

      Scroll() {
        Column({ space: FormMetrics.sectionGap }) {
          // Name section
          Column({ space: Metrics.s2 }) {
            Text(t('session.project.name'))
              .fontSize(Type.text3)
              .fontWeight(FontWeight.Medium)
              .fontColor($r('app.color.fg3'))
              .padding({ left: Metrics.pad, right: Metrics.pad })
              .width('100%')
            Column() {
              TextInput({
                text: this.projectTitleText,
                placeholder: this.primaryFolder() !== undefined ? folderLabel(this.primaryFolder() ?? '') : t('session.project.name')
              })
                .id('project.edit.name')
                .fontSize(Type.text1)
                .fontColor($r('app.color.fg1'))
                .placeholderColor($r('app.color.fg3'))
                .backgroundColor(Color.Transparent)
                .height(FormMetrics.row)
                .padding({ left: Metrics.pad, right: Metrics.pad })
                .width('100%')
                .onChange((v: string) => {
                  this.projectTitleText = v;
                })
                .onSubmit(() => this.save())
            }
            .width('100%')
            .backgroundColor($r('app.color.form_row'))
            .borderRadius(FormMetrics.radius)
            .clip(true)
          }
          .width('100%')

          // Folders section
          Column({ space: Metrics.s2 }) {
            Text(t('session.project.folders'))
              .fontSize(Type.text3)
              .fontWeight(FontWeight.Medium)
              .fontColor($r('app.color.fg3'))
              .padding({ left: Metrics.pad, right: Metrics.pad })
              .width('100%')
            Column() {
              ForEach(this.folders, (folder: string, index: number) => {
                this.folderItem(folder, index)
              }, (folder: string, index: number) => `${folder}:${index}:${this.folders.length}`)
              if (this.folders.length > 0) {
                Divider()
                  .color($r('app.color.line'))
                  .margin({ left: Metrics.pad + Metrics.rowMark + Metrics.gap })
              }
              Row({ space: Metrics.gap }) {
                Lucide({ name: 'folderPlus', tint: $r('app.color.fg2'), extent: Metrics.rowMark })
                Text(t('session.project.addFolder'))
                  .fontSize(Type.text1)
                  .fontColor($r('app.color.fg1'))
                  .layoutWeight(1)
              }
              .id('project.edit.addFolder')
              .width('100%')
              .height(FormMetrics.row)
              .padding({ left: Metrics.pad, right: Metrics.pad })
              .onClick(() => {
                if (this.otherFolders().length === 0) {
                  this.promptAddPath();
                } else {
                  this.addMenu = true;
                }
              })
              .bindMenu(this.addMenu, this.addFolderMenu(), menuOptions(() => {
                this.addMenu = false;
              }, Placement.BottomLeft))
            }
            .width('100%')
            .backgroundColor($r('app.color.form_row'))
            .borderRadius(FormMetrics.radius)
            .clip(true)
            Text(t('session.project.foldersDesc'))
              .fontSize(Type.text3)
              .fontColor($r('app.color.fg3'))
              .padding({ left: Metrics.pad, right: Metrics.pad })
              .width('100%')
          }
          .width('100%')

          // Remove from list
          Column() {
            Row() {
              Text(t('session.project.remove'))
                .fontSize(Type.text1)
                .fontColor($r('app.color.danger'))
                .layoutWeight(1)
            }
            .id('project.edit.remove')
            .width('100%')
            .height(FormMetrics.row)
            .padding({ left: Metrics.pad, right: Metrics.pad })
            .onClick(() => this.removeProject())
          }
          .width('100%')
          .backgroundColor($r('app.color.form_row'))
          .borderRadius(FormMetrics.radius)
          .clip(true)
        }
        .constraintSize({ maxWidth: Metrics.contentW })
        .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.s2, bottom: Metrics.page })
        .width('100%')
      }
      .align(Alignment.Top)
      .scrollBar(BarState.Off)
      .edgeEffect(EdgeEffect.Spring)
      .layoutWeight(1)
    }
    .backgroundColor($r('app.color.form_page'))
    .height('100%')
    .width('100%')
  }
}
