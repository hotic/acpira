import { image } from '@kit.ImageKit';
import { Metrics, WebMetrics, WebType } from '../design/Tokens';
import { ChatImages, LoadedPhoto, Photo } from '../store/ChatImages';
import { t } from '../store/L10n';
import { imageRendering } from '../store/Prefs';
import { Lucide } from './Glyphs';

/** Image.sourceSize takes vp. Keep each preview's pixel budget independent of the device density. */
@ComponentV2
struct PhotoSurface {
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

  aboutToDisappear(): void {
    this.visible = false;
    this.stop();
  }

  private stop(): void {
    this.generation++;
    this.wake?.();
    this.wake = undefined;
    this.frame = undefined;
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
    if (!photo.bytes) return;
    const generation = ++this.generation;
    let source: image.ImageSource | undefined = undefined;
    try {
      source = image.createImageSource(photo.bytes.buffer);
      let due = Date.now();
      while (generation === this.generation) {
        const original = this.original;
        const bitmap = await source.createPixelMap({ index: this.index, desiredSize: photo.pixels(original) });
        if (generation !== this.generation || original !== this.original) {
          bitmap.release();
          continue;
        }
        this.frame = bitmap;
        const delay = photo.delays[this.index];
        due = Math.max(Date.now(), due + (delay < 11 ? 100 : Math.max(20, delay)));
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, Math.max(0, due - Date.now()));
          this.wake = (): void => { clearTimeout(timer); resolve(); };
        });
        if (generation !== this.generation) break;
        this.wake = undefined;
        if (original === this.original) this.index = (this.index + 1) % photo.delays.length;
        else due = Date.now();
      }
    } catch (_) {
      // Native Image can still play formats whose individual frames ImageKit cannot expose.
      if (generation === this.generation) this.frame = undefined;
    } finally {
      source?.release();
    }
  }

  build() {
    Image(this.frame ?? this.picture.src)
      .syncLoad(this.syncLoad)
      .interpolation(imageRendering.interpolation)
      .objectFit(this.tile ? ImageFit.Cover : ImageFit.Contain)
      .sourceSize(this.decodeSize())
      .width(this.full ? '100%' : this.tile ? WebMetrics.thumb : undefined)
      .height(this.full ? '100%' : this.tile ? WebMetrics.thumb : undefined)
      .constraintSize({ maxHeight: this.full ? '100%' : this.limit, maxWidth: '100%' })
      .borderRadius(this.full ? 0 : this.tile ? this.tileRadius : Metrics.rLg)
      .onVisibleAreaChange([0], (visible: boolean) => {
        if (visible === this.visible) return;
        this.visible = visible;
        if (visible) this.play();
        else this.stop();
      })
      .onComplete((event) => {
        if (event && this.picture.animated && !this.picture.width && event.width > 0) this.measured(event.width, event.height);
      })
      .onError(() => this.failed())
  }
}

function measuredPhoto(source: LoadedPhoto, width: number, height: number): LoadedPhoto {
  const photo = new LoadedPhoto();
  photo.src = source.src;
  photo.animated = source.animated;
  photo.width = width;
  photo.height = height;
  return photo;
}

/** The tapped card passes its bytes straight through. Other pages resolve only as they come into view. */
@ComponentV2
export struct PhotoGallery {
  @Require @Param pages: Photo[];
  @Require @Param images: ChatImages;
  @Require @Param start: number;
  @Require @Param tapped: LoadedPhoto;
  @Event close: () => void = () => {};
  @Local current: number = 0;
  @Local loaded: Map<number, LoadedPhoto> = new Map<number, LoadedPhoto>();
  @Local originals: Set<number> = new Set<number>();
  @Local failed: Set<number> = new Set<number>();
  @Local bars: boolean = true;
  private pending: Set<number> = new Set<number>();

  aboutToAppear(): void {
    this.current = this.start;
    this.loaded.set(this.current, this.tapped);
  }

  private async select(index: number): Promise<void> {
    this.current = index;
    for (const i of this.loaded.keys()) {
      if (Math.abs(i - index) > 1 && i !== this.start) this.loaded.delete(i);
    }
    if (this.pending.has(index) || this.loaded.has(index)) return;
    this.pending.add(index);
    this.failed.delete(index);
    try {
      const photo = await this.images.load(this.pages[index]);
      if (Math.abs(this.current - index) <= 1) this.loaded.set(index, photo);
    } catch (_) {
      this.failed.add(index);
    } finally {
      this.pending.delete(index);
    }
  }

  build() {
    Stack() {
      Swiper() {
        ForEach(this.pages, (_: Photo, i: number) => {
          Stack() {
            if (this.loaded.has(i)) {
              PhotoSurface({
                picture: this.loaded.get(i)!, full: true, original: this.originals.has(i),
                measured: (w: number, h: number) => {
                  const p = this.loaded.get(i);
                  if (p) this.loaded.set(i, measuredPhoto(p, w, h));
                },
                failed: () => { this.loaded.delete(i); this.failed.add(i); }
              })
            } else if (this.failed.has(i)) {
              Lucide({ name: 'image', tint: Color.White, extent: Metrics.iconCtl })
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

        if (this.loaded.get(this.current)?.hasOriginal() && !this.originals.has(this.current)) {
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
  @Param limit: number = WebMetrics.agentImage;
  @BuilderParam placeholder: () => void;
  @Local picture: LoadedPhoto | undefined = undefined;
  @Local open: boolean = false;
  private request: number = 0;
  private pages: Photo[] = [];
  private start: number = 0;

  aboutToAppear(): void {
    const cached = this.images.peek(new Photo(this.uri, this.blob, this.mime));
    if (cached !== undefined) {
      this.picture = cached;
      return;
    }
    this.load();
  }

  aboutToDisappear(): void {
    this.request++;
  }

  @Monitor('uri', 'blob', 'mime')
  private async load(): Promise<void> {
    const request = ++this.request;
    this.picture = undefined;
    this.open = false;
    try {
      const p = await this.images.load(new Photo(this.uri, this.blob, this.mime));
      if (request === this.request) this.picture = p;
    } catch (_) {
      // Keep the original file label or attachment glyph when a source is unavailable.
    }
  }

  @Builder
  viewer() {
    if (this.picture !== undefined) {
      PhotoGallery({ pages: this.pages, start: this.start, images: this.images, tapped: this.picture,
        close: () => { this.open = false; } })
    }
  }

  build() {
    if (this.picture !== undefined) {
      PhotoSurface({
        picture: this.picture, limit: this.limit, tile: this.tile, tileRadius: this.tileRadius, syncLoad: this.shareSnapshot,
        failed: () => { this.picture = undefined; },
        measured: (w: number, h: number) => { if (this.picture) this.picture = measuredPhoto(this.picture, w, h); }
      })
        .accessibilityText(this.label || t('common.previewImage', new Map<string, string>([['name', t('common.image')]])))
        .onClick(() => {
          const tapped = new Photo(this.uri, this.blob, this.mime);
          this.pages = this.images.pages(tapped);
          this.start = Math.max(0, this.pages.findIndex((p: Photo) => p.key() === tapped.key()));
          this.open = true;
        })
        .bindContentCover(this.open, this.viewer(), {
          modalTransition: ModalTransition.ALPHA, backgroundColor: Color.Black, onDisappear: () => { this.open = false; }
        })
    } else {
      this.placeholder()
    }
  }
}
