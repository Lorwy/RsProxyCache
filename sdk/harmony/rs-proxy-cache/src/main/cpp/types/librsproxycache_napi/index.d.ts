export const start: (directory: string, capacity: number, hosts: string, headers?: string, scope?: string) => string | null;
export const playbackUrl: (source: string) => string | null;
export const close: () => void;
export const enableAcceptanceLog: () => void;