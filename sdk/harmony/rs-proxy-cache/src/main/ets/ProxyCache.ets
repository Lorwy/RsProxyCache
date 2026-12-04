import rpc from 'librsproxycache_napi.so';

/** Process-wide proxy. Perform startup and shutdown off the UI thread. */
export class ProxyCache {
  private constructor() {}

  /**
   * Opt-in acceptance logging (OHOS). Installs a process-wide DEBUG hilog
   * subscriber (tag RpcProxy) so host-side acceptance can assert cache hits
   * and origin fetches. Not called by start(); normal consumers get no
   * global subscriber.
   */
  static enableAcceptanceLog(): void {
    rpc.enableAcceptanceLog();
  }

  /**
   * Starts the proxy. originHeaders optionally binds fixed headers to explicit
   * HTTPS origins ("https://host" or "https://host:port"); every request and
   * redirect hop is re-matched, and plain HTTP or unbound targets receive none
   * of them. Values may be credentials; keep them out of logs. Headers managed
   * by the proxy (Host, Range, Accept-Encoding, conditional and hop-by-hop
   * headers) are rejected.
   *
   * cacheScope is a non-sensitive label (for example an account id) bound to
   * the cache directory; it is required when originHeaders is non-empty.
   * Reusing a directory under a different scope fails startup instead of
   * serving content fetched under previous credentials.
   */
  static start(cacheDirectory: string, capacityBytes: number, originHosts: string[],
               originHeaders?: Record<string, Record<string, string>>, cacheScope?: string): void {
    if (capacityBytes < 0) {
      throw new Error('Negative cache capacity');
    }
    for (const host of originHosts) {
      if (host.includes(',')) {
        throw new Error('Expected individual hosts');
      }
    }
    const headers: string = JSON.stringify(originHeaders ?? {});
    const error: string | null =
      rpc.start(cacheDirectory, capacityBytes, originHosts.join(','), headers, cacheScope ?? '');
    if (error !== null) {
      throw new Error(error);
    }
  }

  static playbackUrl(source: string): string {
    const url: string | null = rpc.playbackUrl(source);
    if (url === null) {
      throw new Error('Proxy unavailable or source invalid or disallowed');
    }
    return url;
  }

  static close(): void {
    rpc.close();
  }

  /** Starts or joins an offline cache task and returns its JSON status. */
  static startDownload(source: string, bandwidth: number): string {
    if (bandwidth < 0) {
      throw new Error('Negative HLS bandwidth');
    }
    const status: string | null = rpc.downloadStart(source, bandwidth);
    if (status === null) {
      throw new Error('Proxy unavailable or source invalid or disallowed');
    }
    return status;
  }

  /** Returns the task's JSON status, or null if there is no task. */
  static downloadProgress(source: string): string | null {
    return rpc.downloadProgress(source);
  }

  /** Requests cancellation and returns the current JSON status, or null if there is no task. */
  static cancelDownload(source: string): string | null {
    return rpc.downloadCancel(source);
  }
}