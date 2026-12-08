export const LIMIT: number;
export function oversizedUnits(file: string, source: string): Promise<{ line: number; name: string; lines: number }[]>;
export function checkSourceUnits(paths?: string[]): Promise<string[]>;
export function sourceUnitBuildStart(): Promise<void>;
