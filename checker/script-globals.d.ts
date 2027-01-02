declare var console: {
  log(...args: unknown[]): void;
  info(...args: unknown[]): void;
  warn(...args: unknown[]): void;
  error(...args: unknown[]): void;
  debug(...args: unknown[]): void;
};

declare const rs3: {
  list(): Array<Record<string, string>>;
  get(key: string): string;
  insert(value: string | Record<string, string>): Record<string, string>;
  delete(key: string): string;
  patch(key: string): string;
};
