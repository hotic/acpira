import { image } from '@kit.ImageKit';
import { Metrics, WebMetrics, WebType } from '../design/Tokens';
import { ChatImages, isPathPhoto, LoadedPhoto, Photo } from '../store/ChatImages';
import { t } from '../store/L10n';
import { imageRendering } from '../store/Prefs';
import { Lucide } from './Glyphs';

/** Image.sourceSize takes vp. Keep each preview's pixel budget independent of the device density. */
@ComponentV2
export struct PhotoSurface {
  @Require @Param picture: LoadedPhoto;
  @Param original: boolean = false;
  @Param full: boolean = false;
  @Param tile: boolean = false;
  @Param tileRadius: number = Metrics.rSm;
  @Param limit: number = WebMetrics.agentImage;
  @Param syncLoad: boolean = false;
  @Event failed: () => void = () => {};
  @Event measured: (width: number, height: number) => void = () => {};

  @Local frame: image.PixelMap | undefined = undefined;
  @Local fallback: string = '';
  private visible: boolean = false;
  private generation: number = 0;
  private index: number = 0;
  private wake?: () => void;

  private decodeSize(): ImageSourceSize | undefined {
    const p = this.picture;
    if (!p.animated || !p.width || !p.height) return undefined;
    const size = p.pixels(this.original);
    const ui = this.getUIContext();
    return { width: ui.px2vp(size.width), height: ui.px2vp(size.height) };
  }

  aboutToAppear(): void {
    // Off-screen share snapshots have no visibility callback and capture the first build.
    const photo = this.picture;
    if (!this.syncLoad || !photo.bytes) return;
    let source: image.ImageSource | undefined = undefined;
    try {
      source = image.createImageSource(photo.bytes.buffer);
      this.frame = source.createPixelMapSync({ index: 0, desiredSize: photo.pixels(false) });
    } catch (_) {
      this.fallback = photo.dataUrlSync();
    } finally {
      source?.release();
    }
  }

  aboutToDisappear(): void {
    this.visible = false;
    this.stop();
  }

  private stop(): void {
    this.generation++;
    this.wake?.();
    this.wake = undefined;
    this.frame = undefined;
    this.fallback = '';
  }

  @Monitor('picture')
  private changed(): void {
    this.stop();
    this.index = 0;
    if (this.visible) this.play();
  }

  @Monitor('original')
  private upgrade(): void {
    this.wake?.();
  }

  /** One decoder per visible image. Re-read the same frame on upgrade, including during a long hold. */
  private async play(): Promise<void> {
    const photo = this.picture;
    if (!photo.bytes || this.syncLoad) return;
    const generation = ++this.generation;
    let source: image.ImageSource | undefined = undefined;
    try {
      source = image.createImageSource(photo.bytes.buffer);
      let delays = photo.delays;
      let due = Date.now();
      while (generation === this.generation) {
        const original = this.original;
        const bitmap = await source.createPixelMap({ index: this.index, desiredSize: photo.pixels(original) });
        if (generation !== this.generation || original !== this.original) {
          bitmap.release();
          continue;
        }
        this.frame = bitmap;
        // Put the first frame on screen before asking the decoder to scan the animation.
        if (delays.length === 0) {
          delays = await source.getDelayTimeList();
          if (generation !== this.generation) break;
          if (delays.length < 2) throw new Error('Missing frame delays');
          photo.delays = delays;
          if (original !== this.original) continue;
        }
        const delay = delays[this.index];
        due = Math.max(Date.now(), due + (delay < 11 ? 100 : Math.max(20, delay)));
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, Math.max(0, due - Date.now()));
          this.wake = (): void => { clearTimeout(timer); resolve(); };
        });
        if (generation !== this.generation) break;
        this.wake = undefined;
        if (original === this.original) this.index = (this.index + 1) % delays.length;
        else due = Date.now();
      }
    } catch (_) {
      // Native Image can still play formats whose individual frames ImageKit cannot expose.
      if (generation !== this.generation) return;
      try {
        const src = await photo.dataUrl();
        if (generation !== this.generation) return;
        this.fallback = src;
        this.frame = undefined;
      } catch (_) {
        if (generation === this.generation) this.failed();
      }
    } finally {
      source?.release();
    }
  }

  build() {
    Stack() {
      if (this.frame || this.fallback || this.picture.src) {
        Image(this.frame ?? (this.fallback || this.picture.src))
          .syncLoad(this.syncLoad)
          .interpolation(imageRendering.interpolation)
          .objectFit(this.tile ? ImageFit.Cover : ImageFit.Contain)
          .sourceSize(this.decodeSize())
          .width(this.full ? '100%' : this.tile ? WebMetrics.thumb : undefined)
          .height(this.full ? '100%' : this.tile ? WebMetrics.thumb : undefined)
          .constraintSize({ maxHeight: this.full ? '100%' : this.limit, maxWidth: '100%' })
          .borderRadius(this.full ? 0 : this.tile ? this.tileRadius : Metrics.rLg)
          .onComplete((event) => {
            if (event && this.picture.animated && !this.picture.width && event.width > 0) this.measured(event.width, event.height);
          })
          .onError(() => this.failed())
      } else {
        // Reserve space for the visible-area callback without starting a second native GIF decoder.
        Stack() {
          LoadingProgress().width(Metrics.icon).height(Metrics.icon).color(this.full ? Color.White : $r('app.color.fg2'))
        }
        .width(this.full ? '100%' : this.tile ? WebMetrics.thumb : this.decodeSize()?.width)
        .height(this.full ? '100%' : this.tile ? WebMetrics.thumb : this.decodeSize()?.height)
        .constraintSize({ maxHeight: this.full ? '100%' : this.limit, maxWidth: '100%' })
      }
    }
    .onVisibleAreaChange([0], (visible: boolean) => {
      if (this.syncLoad || visible === this.visible) return;
      this.visible = visible;
      if (visible) this.play();
      else this.stop();
    })
  }
}

function measuredPhoto(source: LoadedPhoto, width: number, height: number): LoadedPhoto {
  const photo = new LoadedPhoto();
  photo.src = source.src;
  photo.mime = source.mime;
  photo.animated = source.animated;
  photo.width = width;
  photo.height = height;
  return photo;
}

/** A card and its gallery page share one result, even when opened before the download finishes.
 * Rebinding a row creates a new slot so late completions can only update the old one. */
@ObservedV2
class PhotoSlot {
  photo: Photo;
  @Trace picture: LoadedPhoto | undefined = undefined;
  @Trace failed: boolean = false;

  constructor(photo: Photo = new Photo()) {
    this.photo = photo;
  }

  start(images: ChatImages, snapshot: boolean = false): void {
    if (!this.photo.key()) return;
    this.picture = images.peek(this.photo);
    // A path can change in place. Keep the cached picture visible while checking the new blob.
    if (this.picture && (snapshot || !isPathPhoto(this.photo))) return;
    this.load(images);
  }

  async load(images: ChatImages): Promise<void> {
    this.failed = false;
    try {
      this.picture = await images.load(this.photo);
    } catch (_) {
      if (!this.picture) this.failed = true;
    }
  }

  fail(): void {
    this.picture = undefined;
    this.failed = true;
  }

  measure(width: number, height: number): void {
    if (this.picture) this.picture = measuredPhoto(this.picture, width, height);
  }
}

@ComponentV2
export struct PhotoGallery {
  @Require @Param pages: Photo[];
  @Require @Param images: ChatImages;
  @Require @Param start: number;
  @Require @Param tapped: PhotoSlot;
  @Event close: () => void = () => {};
  @Local current: number = 0;
  @Local slots: Map<number, PhotoSlot> = new Map<number, PhotoSlot>();
  @Local originals: Set<number> = new Set<number>();
  @Local bars: boolean = true;

  aboutToAppear(): void {
    this.current = this.start;
    this.slots.set(this.current, this.tapped);
  }

  private select(index: number): void {
    this.current = index;
    for (const i of this.slots.keys()) {
      if (Math.abs(i - index) > 1 && i !== this.start) this.slots.delete(i);
    }
    if (this.slots.has(index)) return;
    const slot = new PhotoSlot(this.pages[index]);
    this.slots.set(index, slot);
    slot.start(this.images);
  }

  private failureMessage(index: number): string {
    const uri = this.pages[index].uri;
    const name = /^data:/i.test(uri) ? '' : uri.split('/').pop();
    return t('attach.loadFailed', new Map<string, string>([['name', name || t('common.image')]]));
  }

  build() {
    Stack() {
      Swiper() {
        ForEach(this.pages, (_: Photo, i: number) => {
          Stack() {
            if (this.slots.get(i)?.picture) {
              PhotoSurface({
                picture: this.slots.get(i)!.picture!, full: true, original: this.originals.has(i),
                measured: (w: number, h: number) => { this.slots.get(i)?.measure(w, h); },
                failed: () => { this.slots.get(i)?.fail(); }
              })
            } else if (this.slots.get(i)?.failed) {
              Column({ space: Metrics.gap }) {
                Text(this.failureMessage(i))
                  .fontColor(Color.White)
                  .fontSize(WebType.text2)
                  .maxLines(1)
                  .textOverflow({ overflow: TextOverflow.Ellipsis })
                  .ellipsisMode(EllipsisMode.CENTER)
                  .padding({ left: Metrics.page, right: Metrics.page })
                Button(t('common.retry'), { type: ButtonType.Capsule })
                  .onClick(() => { this.slots.get(i)?.load(this.images); })
              }
            } else {
              LoadingProgress().width(Metrics.ctl).height(Metrics.ctl).color(Color.White)
            }
          }
          .width('100%')
          .height('100%')
          .onClick(() => { this.bars = !this.bars; })
        }, (_: Photo, i: number) => i.toString())
      }
      .index(this.current)
      .loop(false)
      .indicator(false)
      .onChange((i: number) => { this.select(i); })
      .width('100%')
      .height('100%')

      if (this.bars) {
        Row() {
          Stack() {
            Lucide({ name: 'x', tint: Color.White, extent: Metrics.iconCtl })
          }
          .width(Metrics.barCtl)
          .height(Metrics.barCtl)
          .accessibilityText(t('common.close'))
          .onClick(() => this.close())
          if (this.pages.length > 1) {
            Text(`${this.current + 1} / ${this.pages.length}`)
              .fontSize(WebType.text1)
              .fontColor(Color.White)
              .textAlign(TextAlign.Center)
              .layoutWeight(1)
              .margin({ right: Metrics.barCtl })
          }
        }
        .width('100%')
        .padding({ top: Metrics.s2, left: Metrics.pad, right: Metrics.pad })
        .align(Alignment.TopStart)
        .position({ x: 0, y: 0 })

        if (this.slots.get(this.current)?.picture?.hasOriginal() && !this.originals.has(this.current)) {
          Button(t('mobile.viewOriginal'), { type: ButtonType.Capsule })
            .height(Metrics.barCtl)
            .padding({ left: Metrics.page, right: Metrics.page })
            .fontSize(WebType.text1)
            .fontColor(Color.White)
            .backgroundColor($r('app.color.scrim'))
            .border({ color: $r('app.color.line_strong'), width: Metrics.hairline })
            .margin({ bottom: Metrics.page })
            .onClick(() => { this.originals.add(this.current); })
        }
      }
    }
    .alignContent(Alignment.Bottom)
    .width('100%')
    .height('100%')
    .backgroundColor(Color.Black)
  }
}

@ComponentV2
export struct ChatImage {
  @Consumer('chatImages') images: ChatImages = new ChatImages();
  @Consumer('shareSnapshot') shareSnapshot: boolean = false;
  @Param uri: string = '';
  @Param blob: string = '';
  @Param mime: string = '';
  @Param label: string = '';
  @Param tile: boolean = false;
  @Param tileRadius: number = Metrics.rSm;
  @Param tileFill: ResourceColor = $r('app.color.chip');
  @Param inline: boolean = false;
  @Local slot: PhotoSlot = new PhotoSlot();
  @Local open: boolean = false;
  private pages: Photo[] = [];
  private start: number = 0;

  aboutToAppear(): void {
    this.bindPhoto();
  }

  @Monitor('uri', 'blob', 'mime')
  private bindPhoto(): void {
    this.open = false;
    this.slot = new PhotoSlot(new Photo(this.uri, this.blob, this.mime));
    this.slot.start(this.images, this.shareSnapshot);
  }

  private tap(): void {
    const tapped = this.slot.photo;
    if (!this.interactive) return;
    if (this.slot.failed) {
      this.slot.load(this.images);
      return;
    }
    this.pages = this.images.pages(tapped);
    this.start = Math.max(0, this.pages.findIndex((p: Photo) => p.key() === tapped.key()));
    this.open = true;
  }

  @Builder
  viewer() {
    PhotoGallery({ pages: this.pages, start: this.start, images: this.images, tapped: this.slot,
      close: () => { this.open = false; } })
  }

  @Computed
  get interactive(): boolean {
    return !this.shareSnapshot && this.slot.photo.key().length > 0;
  }

  @Computed
  get message(): string {
    const name = this.label || (this.inline && !/^data:/i.test(this.uri) ? this.uri : '');
    if (!this.interactive || !this.slot.failed) return name;
    return t('attach.loadFailed', new Map<string, string>([['name', name || t('common.image')]]));
  }

  @Builder
  indicator(extent: number) {
    if (this.interactive && !this.slot.failed) {
      LoadingProgress().color($r('app.color.fg2')).width(extent).height(extent)
    } else {
      Lucide({ name: this.interactive ? 'rotateCcw' : 'image', tint: $r('app.color.fg3'), extent: extent })
    }
  }

  @Builder
  caption() {
    if (this.message.length > 0) {
      Text(this.message)
        .fontSize(WebType.text3)
        .lineHeight(WebType.text3Line)
        .fontColor(this.inline ? $r('app.color.fg2') : $r('app.color.fg3'))
        .maxLines(1)
        .textOverflow({ overflow: TextOverflow.Ellipsis })
        .ellipsisMode(EllipsisMode.CENTER)
        .flexShrink(1)
    }
    if (this.interactive && this.slot.failed) {
      Text(t('common.retry')).fontSize(WebType.text3).fontColor($r('app.color.fg1'))
    }
  }

  @Builder
  placeholder() {
    if (this.tile) {
      Stack() {
        this.indicator(Metrics.icon)
      }
      .width(WebMetrics.thumb)
      .height(WebMetrics.thumb)
      .backgroundColor(this.tileFill)
      .borderRadius(this.tileRadius)
    } else if (this.inline) {
      Row({ space: Metrics.s2 }) {
        this.indicator(WebMetrics.icon)
        this.caption()
      }
      .padding({ left: Metrics.gap, right: Metrics.gap })
      .height(WebMetrics.ctl)
      .backgroundColor($r('app.color.chip'))
      .borderRadius(Metrics.rLg)
    } else {
      Column({ space: Metrics.s2 }) {
        this.indicator(Metrics.icon)
        this.caption()
      }
      .justifyContent(FlexAlign.Center)
      .padding(Metrics.pad)
      .height(WebMetrics.agentImage)
      .width('100%')
      .backgroundColor($r('app.color.chip'))
      .borderRadius(Metrics.rLg)
    }
  }

  build() {
    // Bind the cover to a stable node. Swapping out a placeholder must not dismiss an open gallery.
    Stack() {
      if (this.slot.picture) {
        PhotoSurface({
          picture: this.slot.picture, limit: this.inline ? WebMetrics.imageMax : WebMetrics.agentImage,
          tile: this.tile, tileRadius: this.tileRadius, syncLoad: this.shareSnapshot,
          failed: () => this.slot.fail(),
          measured: (w: number, h: number) => this.slot.measure(w, h)
        })
      } else {
        this.placeholder()
      }
    }
    .accessibilityText(this.slot.failed ? this.message + ' ' + t('common.retry') :
      t('common.previewImage', new Map<string, string>([['name', this.label || t('common.image')]])))
    .onClick(() => this.tap())
    .bindContentCover(this.open, this.viewer(), {
      modalTransition: ModalTransition.ALPHA, backgroundColor: Color.Black, onDisappear: () => { this.open = false; }
    })
  }
}
