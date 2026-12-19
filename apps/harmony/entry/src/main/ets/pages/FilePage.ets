import { Metrics, Type, WebType } from '../design/Tokens';
import { GlassButton } from '../components/Chrome';
import { copyText } from '../components/Copy';
import { LazyDataSource } from '../store/LazyDataSource';
import { ProjectFile } from '../store/ProjectFile';

/** A single projectFile response. Only visible lines create Text nodes, including on a jump to a source line. */
@ComponentV2
struct FileLines {
  @Require @Param text: string;
  @Param line: number = 0;
  private rows: LazyDataSource<string> = new LazyDataSource<string>();

  aboutToAppear(): void {
    let index = 0;
    this.rows.replace(this.text.split(/\r?\n/), () => String(index++));
  }

  build() {
    List({ initialIndex: Math.max(0, Math.min(this.rows.totalCount(), this.line) - 1) }) {
      LazyForEach(this.rows, (value: string, index: number) => {
        ListItem() {
          Row({ space: Metrics.s3 }) {
            Text(String(index + 1).padStart(String(this.rows.totalCount()).length, ' '))
              .fontFamily('monospace')
              .fontSize(WebType.mono)
              .lineHeight(WebType.monoLine)
              .fontColor($r('app.color.fg3'))
            Text(value)
              .fontFamily('monospace')
              .fontSize(WebType.mono)
              .lineHeight(WebType.monoLine)
              .fontColor($r('app.color.fg1'))
              .copyOption(CopyOptions.LocalDevice)
              .layoutWeight(1)
          }
          .alignItems(VerticalAlign.Top)
          .padding({ left: Metrics.pad, right: Metrics.pad })
          .backgroundColor(index + 1 === this.line ? $r('app.color.hover') : Color.Transparent)
          .width('100%')
        }
      }, (value: string, index: number) => String(index))
    }
    .width('100%')
    .height('100%')
  }
}

@ComponentV2
export struct FilePage {
  @Require @Param file: ProjectFile;
  @Event onBack: () => void = () => {};

  aboutToDisappear(): void {
    this.file.close();
  }

  build() {
    Column() {
      Row({ space: Metrics.s2 }) {
        GlassButton({ icon: 'arrowLeft', tag: 'file.back', onTap: this.onBack })
        Text(this.file.target?.path.split(/[\\/]/).pop() ?? '')
          .fontSize(Type.text1)
          .fontWeight(FontWeight.Medium)
          .fontColor($r('app.color.fg_strong'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .textAlign(TextAlign.Center)
          .layoutWeight(1)
        GlassButton({ icon: 'copy', tag: 'file.copyPath', onTap: () => copyText(this.getUIContext(), this.file.target?.path ?? '') })
      }
      .height(Metrics.barCtl + Metrics.gap)
      .padding({ left: Metrics.pad, right: Metrics.pad })
      .width('100%')
      Stack() {
        if (this.file.text !== undefined) {
          FileLines({ text: this.file.text, line: this.file.target?.line ?? 0 })
        } else if (this.file.error.length > 0) {
          Text(this.file.error).fontColor($r('app.color.fg3')).fontSize(Type.text2).padding(Metrics.pad)
        } else {
          LoadingProgress().width(Metrics.barCtl).height(Metrics.barCtl)
        }
      }
      .width('100%')
      .layoutWeight(1)
    }
    .width('100%')
    .height('100%')
  }
}
