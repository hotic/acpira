import { photoAccessHelper } from '@kit.MediaLibraryKit';
import { AlbumPickerComponent, AlbumPickerOptions, AlbumInfo } from '@ohos.file.AlbumPickerComponent';
import { BaseItemInfo, DataType, PhotoBrowserRange, PhotoPickerComponent, PickerController,
  PickerOptions } from '@ohos.file.PhotoPickerComponent';
import { Cmp, Metrics, Type } from '../../design/Tokens';
import { t } from '../../store/L10n';
import { Lucide } from '../Glyphs';

/** One presentation, including the system back gesture while the photo browser is open. */
@ObservedV2
export class PhotoPickerSession {
  controller: PickerController = new PickerController();
  @Trace preview: boolean = false;

  static create(): PhotoPickerSession | undefined {
    try {
      return new PhotoPickerSession();
    } catch (_) {
      // Some system images provide PhotoViewPicker without the embedded picker module.
      return undefined;
    }
  }
}

@ComponentV2
export struct PhotoAttachmentPicker {
  @Require @Param session: PhotoPickerSession;
  @Event close: () => void = () => {};
  @Event add: (uris: string[], originals: boolean) => void = () => {};
  @Local uris: string[] = [];
  @Local originals: boolean = false;
  @Local current: string = '';
  @Local albums: boolean = false;
  @Local albumName: string = '';
  @Local ready: boolean = false;
  @Local actionWidth: number = 0;
  private options: PickerOptions = new PickerOptions();
  private albumOptions: AlbumPickerOptions = new AlbumPickerOptions();

  aboutToAppear(): void {
    this.options.MIMEType = photoAccessHelper.PhotoViewMIMETypes.IMAGE_TYPE;
    this.options.maxSelectNumber = Cmp.maxPhotos;
    this.options.isPhotoTakingSupported = false;
    this.options.isSearchSupported = true;
    this.options.isSlidingSelectionSupported = true;
    this.albumOptions.filterType = photoAccessHelper.PhotoViewMIMETypes.IMAGE_TYPE;
  }

  private showPhoto(uri: string): void {
    this.current = uri;
    this.session.controller.setPhotoBrowserItem(uri, PhotoBrowserRange.SELECTED_ONLY);
  }

  private addLabel(): string {
    return this.uris.length ? `${t('mobile.add')} (${this.uris.length})` : t('mobile.add');
  }

  /** Use the compact iOS action when even the smallest full label would lose the count. */
  private addTitle(): string {
    const label = this.addLabel();
    const ui = this.getUIContext();
    const width = ui.getMeasureUtils().measureText({
      textContent: label, fontSize: Type.text4, fontWeight: FontWeight.Medium
    });
    if (this.actionWidth > 0 && ui.px2vp(width) + Metrics.gap * 2 > this.actionWidth) {
      return this.uris.length ? `+ ${this.uris.length}` : '+';
    }
    return label;
  }

  @Builder
  albumList() {
    AlbumPickerComponent({
      albumPickerOptions: this.albumOptions,
      onAlbumClick: (album: AlbumInfo): boolean => {
        if (!album.uri) return false;
        this.session.controller.setData(DataType.SET_ALBUM_URI, album.uri);
        this.albumName = album.albumName ?? '';
        this.albums = false;
        return true;
      }
    })
    .width('100%')
    .height('100%')
  }

  @Builder
  heading() {
    Row() {
      Blank().width(Metrics.barCtl)
      Row({ space: Metrics.s1 }) {
        Text(this.albumName || t('mobile.attach.photos'))
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg1'))
          .fontWeight(FontWeight.Medium)
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .flexShrink(1)
        Lucide({ name: 'chevronDown', tint: $r('app.color.fg2'), extent: Metrics.icon })
      }
      .height(Metrics.barCtl)
      .layoutWeight(1)
      .justifyContent(FlexAlign.Center)
      .enabled(this.ready)
      .onClick(() => { this.albums = true; })
      .bindSheet(this.albums, this.albumList(), {
        preferType: SheetType.CENTER, height: SheetSize.LARGE, showClose: true, dragBar: true,
        onDisappear: () => { this.albums = false; }
      })
      Stack() {
        Lucide({ name: 'x', tint: $r('app.color.fg1'), extent: Metrics.iconCtl })
      }
      .width(Metrics.barCtl)
      .height(Metrics.barCtl)
      .accessibilityText(t('common.close'))
      .onClick(() => this.close())
    }
    .width('100%')
  }

  @Builder
  thumbnails() {
    Row({ space: Metrics.s2 }) {
      ForEach(this.uris, (uri: string, i: number) => {
        Image(uri)
          .width(Cmp.stagedTile)
          .height(Cmp.stagedTile)
          .objectFit(ImageFit.Cover)
          .borderRadius(Metrics.rMd)
          .border({ width: Cmp.s0_5, color: this.current === uri ? $r('app.color.fg1') : Color.Transparent })
          .accessibilityText(t('common.previewImage', new Map<string, string>([['name', (i + 1).toString()]])))
          .accessibilitySelected(this.current === uri)
          .onClick(() => this.showPhoto(uri))
      }, (uri: string) => uri)
    }
    .width('100%')
    .padding({ left: Metrics.pad, right: Metrics.pad, bottom: Metrics.s2 })
  }

  @Builder
  controls() {
    // Equal side columns keep the centre fixed when Preview disappears or the count changes.
    Row({ space: Metrics.s2 }) {
      Row() {
        if (!this.session.preview) {
          Text(t('mobile.attach.preview'))
            .fontSize(Type.text1)
            .minFontSize(Type.text4)
            .maxFontSize(Type.text1)
            .maxLines(1)
            .height(Metrics.barCtl)
            .constraintSize({ minWidth: Metrics.barCtl })
            .fontColor(this.uris.length > 0 ? $r('app.color.fg1') : $r('app.color.fg3'))
            .enabled(this.ready && this.uris.length > 0)
            .onClick(() => this.showPhoto(this.uris[0]))
        }
      }
      .layoutWeight(1)
      Row({ space: Metrics.s2 }) {
        Stack() {
          if (this.originals) {
            Lucide({ name: 'check', extent: Cmp.chevron, tint: $r('app.color.btn1_fg') })
          }
        }
        .width(Metrics.icon)
        .height(Metrics.icon)
        .borderRadius(Metrics.icon / 2)
        .border({ color: $r('app.color.fg1'), width: Cmp.s0_5 })
        .backgroundColor(this.originals ? $r('app.color.btn1_bg') : Color.Transparent)
        Text(t('mobile.attach.originals'))
          .maxFontSize(Type.text1)
          .minFontSize(Type.text4)
          .maxLines(1)
          .flexShrink(1)
          .fontColor($r('app.color.fg1'))
      }
      .height(Metrics.barCtl)
      // Mirror the checkbox and gap so the label itself stays on the centre line.
      .padding({ right: Metrics.icon + Metrics.s2 })
      .constraintSize({ maxWidth: '50%' })
      .accessibilityGroup(true)
      .accessibilityText(t('mobile.attach.originals'))
      .accessibilityChecked(this.originals)
      .onClick(() => { this.originals = !this.originals; })
      Row() {
        Text(this.addTitle())
          .fontSize(Type.text1)
          .fontWeight(FontWeight.Medium)
          .fontColor($r('app.color.btn1_fg'))
          .maxLines(1)
          .minFontSize(Type.text4)
          .maxFontSize(Type.text1)
          .height(Metrics.chatRow)
          .padding({ left: Metrics.gap, right: Metrics.gap })
          .borderRadius(Metrics.chatRow / 2)
          .backgroundColor($r('app.color.btn1_bg'))
          .opacity(this.uris.length ? 1 : Cmp.gooRecede)
      }
      .layoutWeight(1)
      .height(Metrics.barCtl)
      .justifyContent(FlexAlign.End)
      .onAreaChange((_: Area, now: Area) => { this.actionWidth = Number(now.width); })
      .accessibilityText(this.addLabel())
      .enabled(this.uris.length > 0)
      .onClick(() => this.add(this.uris.slice(), this.originals))
    }
    .width('100%')
    .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.s1, bottom: Metrics.s1 })
  }

  build() {
    Column() {
      if (!this.session.preview) {
        this.heading()
      }
      // Keep the native grid mounted. It owns the grants, full-size viewer and selection checkmarks.
      PhotoPickerComponent({
        pickerOptions: this.options,
        pickerController: this.session.controller,
        onPickerControllerReady: () => { this.ready = true; },
        onSelect: (uri: string) => {
          if (uri && !this.uris.includes(uri)) this.uris = this.uris.concat(uri);
        },
        onDeselect: (uri: string) => { this.uris = this.uris.filter((item: string) => item !== uri); },
        onSelectedItemsDeleted: (items: BaseItemInfo[]) => {
          this.uris = this.uris.filter((uri: string) => !items.some((item: BaseItemInfo) => item.uri === uri));
        },
        onCurrentAlbumDeleted: () => { this.albumName = ''; },
        onEnterPhotoBrowser: (): boolean => { this.session.preview = true; return true; },
        onExitPhotoBrowser: (): boolean => { this.session.preview = false; this.current = ''; return true; },
        onPhotoBrowserChanged: (item: BaseItemInfo): boolean => { this.current = item.uri ?? ''; return true; }
      })
      .width('100%')
      .layoutWeight(1)
      if (this.session.preview && this.uris.length > 0) {
        this.thumbnails()
      }
      this.controls()
    }
    .width('100%')
    .height('100%')
    .backgroundColor($r('app.color.bg0'))
  }
}
