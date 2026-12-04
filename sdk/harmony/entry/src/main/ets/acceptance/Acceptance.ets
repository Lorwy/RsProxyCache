import { media } from '@kit.MediaKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { fileIo } from '@kit.CoreFileKit';
import { url } from '@kit.ArkTS';
import { common } from '@kit.AbilityKit';
import { BusinessError } from '@kit.BasicServicesKit';
import { ProxyCache } from 'rs-proxy-cache';

/** Drives the acceptance sequence and reports markers through hilog. */
export class Acceptance {
  private static started: boolean = false;
  private static source: string = '';
  private static extraHosts: string = '';
  private static hls: boolean = false;
  private static fileCheck: boolean = false;
  private static cacheRun: string = 'default';
  private static expectedBytes: number = 0;
  private static rawUrl: string = '';
  private static player: media.AVPlayer | null = null;
  private static savedContext: common.UIAbilityContext | null = null;
  private static savedSurface: string = '';

  static restart(): void {
    Acceptance.started = false;
    if (Acceptance.savedContext) {
      Acceptance.run(Acceptance.savedContext, Acceptance.savedSurface);
    }
  }

  static configure(params: Record<string, Object> | undefined): void {
    if (!params) {
      return;
    }
    const source = params['source'];
    if (typeof source === 'string') {
      Acceptance.source = source;
    }
    const hosts = params['hosts'];
    if (typeof hosts === 'string') {
      Acceptance.extraHosts = hosts;
    }
    const hls = params['hls'];
    Acceptance.hls = hls === 'true' || hls === true;
    const fileCheck = params['fileCheck'];
    Acceptance.fileCheck = fileCheck === 'true' || fileCheck === true;
    const run = params['cacheRun'];
    if (typeof run === 'string') {
      Acceptance.cacheRun = run;
    }
    const expected = params['expectedBytes'];
    if (typeof expected === 'number' && expected > 0) {
      Acceptance.expectedBytes = expected;
    }
    const raw = params['rawUrl'];
    if (typeof raw === 'string') {
      Acceptance.rawUrl = raw;
    }
  }

  static async run(context: common.UIAbilityContext, surfaceId: string): Promise<void> {
    if (Acceptance.started) {
      return;
    }
    Acceptance.started = true;
    Acceptance.savedContext = context;
    Acceptance.savedSurface = surfaceId;
    try {
      if (Acceptance.rawUrl) {
        Acceptance.log('RAW_URL ' + Acceptance.rawUrl);
        await Acceptance.playAndSeek(Acceptance.rawUrl, surfaceId);
        if (Acceptance.player) {
          await Acceptance.player.release();
          Acceptance.player = null;
        }
        Acceptance.log('ACCEPTANCE PASSED');
        return;
      }
      if (!Acceptance.source) {
        throw new Error('missing source parameter');
      }
      const dir = context.cacheDir + '/video-' + Acceptance.cacheRun;
      const hosts: string[] = [url.URL.parseURL(Acceptance.source).hostname];
      for (const extra of Acceptance.extraHosts.split(',')) {
        if (extra.trim()) {
          hosts.push(extra.trim());
        }
      }
      ProxyCache.enableAcceptanceLog();
      ProxyCache.start(dir, 64 * 1024 * 1024, hosts);
      Acceptance.log('PROXY_STARTED hosts=' + hosts.join('|'));
      const address = ProxyCache.playbackUrl(Acceptance.source);
      Acceptance.log('PLAYBACK_URL ' + address);
      Acceptance.log('PLAYBACK_URL ' + address);
      await Acceptance.playAndSeek(address, surfaceId);
      if (Acceptance.fileCheck) {
        Acceptance.checkPublished(dir, Acceptance.source, Acceptance.hls);
      }
      if (Acceptance.player) {
        await Acceptance.player.release();
        Acceptance.player = null;
      }
      Acceptance.log('ACCEPTANCE PASSED');
    } catch (e) {
      const err = e as BusinessError;
      Acceptance.log('ACCEPTANCE FAILED ' + (err.message ?? String(e)));
    }
  }

  private static log(message: string): void {
    hilog.info(0x0000, 'RpcAcceptance', '%{public}s', message);
    AppStorage.setOrCreate('rpcStatus', message);
  }

  private static async awaitWithTimeout(done: Promise<void>, failed: Promise<void>,
                                        ms: number, what: string): Promise<void> {
    let timer = -1;
    const timeout = new Promise<void>((resolve, reject) => {
      timer = setTimeout(() => reject(new Error('timeout waiting for ' + what)), ms);
    });
    try {
      await Promise.race([done, failed, timeout]);
    } finally {
      clearTimeout(timer);
    }
  }

  private static async playAndSeek(address: string, surfaceId: string): Promise<void> {
    const player = await media.createAVPlayer();
    let firstFrame: () => void = () => {};
    const firstFrameDone = new Promise<void>((resolve) => {
      firstFrame = resolve;
    });
    let seekReached: () => void = () => {};
    const seekDone = new Promise<void>((resolve) => {
      seekReached = resolve;
    });
    let fail: (e: Error) => void = () => {};
    const failed = new Promise<void>((resolve, reject) => {
      fail = reject;
    });
    let seekTarget = -1;
    player.on('stateChange', (state: string) => {
      if (state === 'initialized') {
        player.surfaceId = surfaceId;
        player.prepare();
      } else if (state === 'prepared') {
        player.play();
      } else if (state === 'error') {
        fail(new Error('player entered error state'));
      }
    });
    player.on('error', (err: BusinessError) => {
      fail(new Error('player error ' + err.code));
    });
    // First rendered video frame, not merely playback time advancing: an
    // audio-only or unrendered stream must not pass the first-frame gate.
    player.on('startRenderFrame', () => {
      firstFrame();
    });
    // seekDone fires only for an actual seek and reports the landed position,
    // so natural playback reaching the midpoint cannot fake a seek pass.
    player.on('seekDone', (seekTime: number) => {
      if (seekTarget >= 0 && Math.abs(seekTime - seekTarget) <= 1500) {
        seekReached();
      } else {
        fail(new Error(`seek landed at ${seekTime}ms, expected ${seekTarget}ms`));
      }
    });
    player.url = address;
    await Acceptance.awaitWithTimeout(firstFrameDone, failed, 30000, 'first frame');
    Acceptance.log('FIRST_FRAME PASS');
    const duration = player.duration;
    const before = player.currentTime;
    seekTarget = Math.floor(duration / 2);
    if (seekTarget <= before + 5000) {
      throw new Error('seek target is not ahead of current position');
    }
    player.seek(seekTarget);
    await Acceptance.awaitWithTimeout(seekDone, failed, 30000, 'seek');
    Acceptance.log(`SEEK PASS target=${seekTarget}ms from=${before}ms duration=${duration}ms`);
    Acceptance.player = player;
  }

  private static findFile(dir: string, want: string): string | null {
    for (const name of fileIo.listFileSync(dir)) {
      const full = dir + '/' + name;
      if (fileIo.statSync(full).isDirectory()) {
        const nested = Acceptance.findFile(full, want);
        if (nested) {
          return nested;
        }
      } else if (name.includes(want)) {
        return full;
      }
    }
    return null;
  }

  private static checkPublished(dir: string, source: string, hls: boolean): void {
    const segment = source.split('/').pop() ?? '';
    const want = hls ? '.m3u8' : decodeURIComponent(segment);
    const found = Acceptance.findFile(dir, want);
    if (!found) {
      throw new Error('published file not found under ' + dir);
    }
    const size = fileIo.statSync(found).size;
    if (size <= 0) {
      throw new Error('published file is empty: ' + found);
    }
    if (Acceptance.expectedBytes > 0 && size !== Acceptance.expectedBytes) {
      throw new Error(`published size ${size} != expected ${Acceptance.expectedBytes}`);
    }
    Acceptance.log(`FILE PASS ${found} ${size}`);
  }
}