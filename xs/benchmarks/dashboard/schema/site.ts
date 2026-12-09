import type { AxisPolicy } from './model';
export interface MetricConfig { label: string; unit: string; scale: number; axis?: AxisPolicy }
export interface ReportConfig {
  content: string;
  group: string; minLinkMbps: number; receiver: string; peer: string;
  referenceRate: number; baselineRate: number; referenceLabel: string; baselineLabel: string;
  rateExperiment: string; levels: { arm: string; label: string }[];
  comparisonArms: [string, string]; compressionArms: string[]; compressionCorpora: string[];
  armLabels: Record<string, string>;
  fastVerdict: string; baselineVerdict: string; slowVerdict: string;
}
export interface SiteConfig {
  version: 1; title: string; brand: { text: string; mark: string }; ink: boolean;
  runners: { id: string; title: string; description?: string }[];
  hosts: Record<string, string>; links: Record<string, string>;
  views: { id: string; label: string; metric?: string }[];
  metrics: Record<string, MetricConfig>;
  colors: { accent: string; accentDark: string; secondary: string; control: string; palette: string[]; arms: Record<string, string>; directions: Record<string, string> };
  report?: ReportConfig;
}

