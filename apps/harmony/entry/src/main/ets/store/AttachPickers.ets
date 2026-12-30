import { photoAccessHelper } from '@kit.MediaLibraryKit';
import { fileIo, picker } from '@kit.CoreFileKit';
import { cameraPicker } from '@kit.CameraKit';
import { image } from '@kit.ImageKit';
import { util } from '@kit.ArkTS';
import { Attachment } from '../wire/Wire';
import { Cmp } from '../design/Tokens';
import { MESSAGE_BYTES } from '../logic/Composing';
import { t } from './L10n';

// Inline image formats and byte ceiling from packages/shared/attachments.ts. Other originals travel as files.
const IMAGE_TYPES: string[] = ['image/jpeg', 'image/png', 'image/gif', 'image/webp'];
const MAX_IMAGE_BYTES: number = 10 * 1024 * 1024;
// Match the agent's image reader limit. Only compressed copies get this cap.
const MAX_LONG_SIDE: number = 8000;
type PickMode = 'jpeg' | 'original' | 'file';

export function attachmentsTooBig(): string {
  return t('attach.tooBigFile', new Map<string, string>([
    ['name', t('export.label.attachments')], ['mb', `${Math.floor(MESSAGE_BYTES / 4 * 3 / 1048576)}`]
  ]));
}

/** The last path segment of a picked uri, decoded */
function nameOf(uri: string, fallback: string): string {
  const last = uri.split('/').pop() ?? '';
  try {
    return last.length > 0 ? decodeURIComponent(last) : fallback;
  } catch (e) {
    return last.length > 0 ? last : fallback;
  }
}

function close(file: fileIo.File | undefined): void {
  if (file === undefined) {
    return;
  }
  try {
    fileIo.closeSync(file);
  } catch (e) {
    // Already gone
  }
}

/** Keep the short edge readable on scrolling screenshots. Bound the decoded bitmap even on extreme panoramas. */
async function compressedPhoto(fd: number): Promise<ArrayBuffer | undefined> {
  const source = image.createImageSource(fd);
  let map: image.PixelMap | undefined = undefined;
  let packer: image.ImagePacker | undefined = undefined;
  try {
    const size = (await source.getImageInfo()).size;
    const long = Math.max(size.width, size.height);
    const short = Math.min(size.width, size.height);
    const scale = Math.min(1, Cmp.imageSide / (long >= 2 * short ? short : long), MAX_LONG_SIDE / long);
    const target: image.Size = {
      width: Math.max(1, Math.round(size.width * scale)), height: Math.max(1, Math.round(size.height * scale))
    };
    map = await source.createPixelMap({ desiredSize: target });
    packer = image.createImagePacker();
    return await packer.packToData(map, { format: 'image/jpeg', quality: Cmp.jpegQuality });
  } catch (_) {
    // A failed conversion must not send the original with its metadata without an explicit opt-in.
    return undefined;
  } finally {
    await packer?.release();
    await map?.release();
    await source.release();
  }
}

/** The picker URI need not have an extension. Inspect the encoded bytes without rasterizing the original. */
async function originalMime(buffer: ArrayBuffer): Promise<string | undefined> {
  if (buffer.byteLength > MAX_IMAGE_BYTES) return undefined;
  let source: image.ImageSource | undefined = undefined;
  try {
    source = image.createImageSource(buffer);
    const mime = (await source.getImageInfo()).mimeType;
    return IMAGE_TYPES.includes(mime) ? mime : undefined;
  } catch (_) {
    return undefined;
  } finally {
    await source?.release();
  }
}

async function stagePicked(uris: string[], mode: PickMode, warn: (message: string) => void): Promise<Attachment[]> {
  const out: Attachment[] = [];
  let remaining = MESSAGE_BYTES;
  for (const uri of uris) {
    const name = nameOf(uri, mode === 'jpeg' ? 'image.jpg' : 'file');
    let file: fileIo.File | undefined = undefined;
    try {
      file = await fileIo.open(uri, fileIo.OpenMode.READ_ONLY);
      let buffer: ArrayBuffer | undefined = undefined;
      let mime: string | undefined = undefined;
      if (mode === 'jpeg') {
        buffer = await compressedPhoto(file.fd);
        if (!buffer) throw new Error('No image');
        if (buffer.byteLength > MAX_IMAGE_BYTES) {
          warn(t('attach.tooBigImage', new Map<string, string>([['name', name], ['mb', `${MAX_IMAGE_BYTES / 1048576}`]])));
          continue;
        }
        mime = 'image/jpeg';
      } else {
        // Check before allocating. The composer also checks the whole draft, including earlier picks, on return.
        const size = (await fileIo.stat(file.fd)).size;
        if (mode === 'original' && size === 0) throw new Error('Empty photo');
        if (size > Math.floor(remaining / 4) * 3) {
          warn(attachmentsTooBig());
          return [];
        }
        buffer = new ArrayBuffer(size);
        if (await fileIo.read(file.fd, buffer) !== size) throw new Error('Incomplete read');
        if (mode === 'original') mime = await originalMime(buffer);
      }
      const data = await new util.Base64Helper().encodeToString(new Uint8Array(buffer));
      remaining -= data.length;
      if (mime !== undefined) {
        // The strip can use the local URI without keeping a second base64 copy of a large original.
        out.push({ kind: 'image', blob: data, mimeType: mime, name: name, thumb: uri });
      } else {
        out.push({ kind: 'file', uri: uri, name: name, data: data });
      }
    } catch (_) {
      warn(t('attach.loadFailed', new Map<string, string>([['name', name]])));
    } finally {
      close(file);
    }
  }
  return out;
}

/** Both pickers grant read access to just the chosen photos. Only an explicit opt-in keeps original bytes. */
export async function pickPhotos(warn: (message: string) => void, selected?: string[], originals: boolean = false): Promise<Attachment[]> {
  if (selected !== undefined) {
    return stagePicked(selected, originals ? 'original' : 'jpeg', warn);
  }
  // Standalone system picker on devices without the embedded component.
  const options = new photoAccessHelper.PhotoSelectOptions();
  options.MIMEType = photoAccessHelper.PhotoViewMIMETypes.IMAGE_TYPE;
  options.maxSelectNumber = Cmp.maxPhotos;
  options.isOriginalSupported = true;
  try {
    const result = await new photoAccessHelper.PhotoViewPicker().select(options);
    return stagePicked(result.photoUris, result.isOriginalPhoto ? 'original' : 'jpeg', warn);
  } catch (e) {
    return [];
  }
}

/** One photo from the system camera */
export async function takePhoto(context: Context, warn: (message: string) => void): Promise<Attachment[]> {
  // A device without a camera has no picker for it
  if (canIUse('SystemCapability.Multimedia.Camera.Core')) {
    try {
      const profile = new cameraPicker.PickerProfile();
      const result = await cameraPicker.pick(context, [cameraPicker.PickerMediaType.PHOTO], profile);
      if (result.resultCode === 0 && result.resultUri.length > 0) {
        return stagePicked([result.resultUri], 'jpeg', warn);
      }
    } catch (e) {
      return [];
    }
  }
  return [];
}

/** Any files from the system document picker */
export async function pickFiles(context: Context, warn: (message: string) => void): Promise<Attachment[]> {
  const options = new picker.DocumentSelectOptions();
  options.maxSelectNumber = Cmp.maxPhotos;
  let uris: string[] = [];
  try {
    uris = await new picker.DocumentViewPicker(context).select(options);
  } catch (e) {
    return [];
  }
  return stagePicked(uris, 'file', warn);
}
