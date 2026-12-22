import type * as React from 'react';
export interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> { variant?: 'default' | 'primary' | 'danger' | 'ghost'; size?: 'sm' | 'lg'; glyph?: React.ReactNode }
export declare function Button(props: ButtonProps): React.ReactElement;
export interface IconButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> { label: string; native?: boolean; pressed?: boolean; children: React.ReactNode }
export declare function IconButton(props: IconButtonProps): React.ReactElement;
export interface SegmentedControlProps { options: Array<string | { value: string; label: React.ReactNode }>; value?: string; onChange?: (value: string) => void; native?: boolean; label?: string }
export declare function SegmentedControl(props: SegmentedControlProps): React.ReactElement;
export interface ProgressBarProps { value: number; state?: 'active' | 'complete' | 'stopped' | 'error'; thin?: boolean; showLabel?: boolean; label?: string }
export declare function ProgressBar(props: ProgressBarProps): React.ReactElement;
export interface StatusDotProps { state?: 'active' | 'downloading' | 'seeding' | 'stopped' | 'queued' | 'checking' | 'error' | 'warn' | 'dht' | 'connected' | 'disconnected'; label?: string }
export declare function StatusDot(props: StatusDotProps): React.ReactElement;
export interface RateProps { direction?: 'down' | 'up'; value?: string; unit?: string; arrow?: boolean }
export declare function Rate(props: RateProps): React.ReactElement;
export interface LabelChipProps { tone?: 'neutral' | 'accent' | 'cyan' | 'warn' | 'apps' | 'error' | 'skip'; pill?: boolean; children: React.ReactNode }
export declare function LabelChip(props: LabelChipProps): React.ReactElement;
export interface SidebarItemProps extends React.ButtonHTMLAttributes<HTMLButtonElement> { label: React.ReactNode; count?: React.ReactNode; active?: boolean; swatch?: string; dot?: StatusDotProps['state']; native?: boolean }
export declare function SidebarItem(props: SidebarItemProps): React.ReactElement;
export interface CheckboxProps { label: React.ReactNode; checked?: boolean; defaultChecked?: boolean; onChange?: (checked: boolean) => void }
export declare function Checkbox(props: CheckboxProps): React.ReactElement;
export interface TextFieldProps extends React.InputHTMLAttributes<HTMLInputElement> { label?: React.ReactNode; glyph?: React.ReactNode; mono?: boolean }
export declare function TextField(props: TextFieldProps): React.ReactElement;
export interface StatCardProps { label: string; value: React.ReactNode; sub?: React.ReactNode; tone?: 'neutral' | 'down' | 'up' }
export declare function StatCard(props: StatCardProps): React.ReactElement;
export interface SparklineProps { down?: number[]; up?: number[]; width?: number; height?: number; label?: string }
export declare function Sparkline(props: SparklineProps): React.ReactElement;
export interface ContextMenuItem { label: string; hint?: string; danger?: boolean; active?: boolean; onSelect?: () => void }
export interface ContextMenuProps { items: Array<ContextMenuItem | '-'>; label?: string; style?: React.CSSProperties }
export declare function ContextMenu(props: ContextMenuProps): React.ReactElement;
export interface Torrent { name: string; size: string; pct: number; state?: 'downloading' | 'seeding' | 'stopped' | 'queued' | 'checking' | 'error'; status?: string; down?: string; up?: string; eta?: string; ratio?: string; label?: string }
export interface TorrentRowProps { torrent: Torrent; selected?: boolean; onClick?: () => void }
export declare function TorrentRow(props: TorrentRowProps): React.ReactElement;
export interface ThroughputChartProps { down: number[]; up?: number[]; title?: string; peak?: string; height?: number }
export declare function ThroughputChart(props: ThroughputChartProps): React.ReactElement;
export interface PanelProps { title?: string; children?: React.ReactNode; style?: React.CSSProperties }
export declare function Panel(props: PanelProps): React.ReactElement;
export interface VolumeMeterProps { path: string; detail?: string; pct: number; tone?: 'accent' | 'up' }
export declare function VolumeMeter(props: VolumeMeterProps): React.ReactElement;
export interface LabelUsageRow { label: string; size: string; color: string; pct?: number; bytes?: number }
export interface LabelUsageProps { rows: LabelUsageRow[] }
export declare function LabelUsage(props: LabelUsageProps): React.ReactElement;
export interface PieceMapProps { value: number; downloading?: boolean; count?: number; columns?: number }
export declare function PieceMap(props: PieceMapProps): React.ReactElement;
export interface DialogProps { title: string; description?: string; variant?: 'modal' | 'sheet'; onClose?: () => void; footer?: React.ReactNode; footerStart?: React.ReactNode; children?: React.ReactNode; style?: React.CSSProperties }
export declare function Dialog(props: DialogProps): React.ReactElement;
export interface DropzoneProps { title?: string; hint?: string; accept?: string; over?: boolean; onFiles?: (files: FileList) => void }
export declare function Dropzone(props: DropzoneProps): React.ReactElement;
export interface SettingsRowProps { label: React.ReactNode; hint?: string; unit?: React.ReactNode; id?: string; children: React.ReactNode }
export declare function SettingsRow(props: SettingsRowProps): React.ReactElement;
export interface ToggleProps { label?: React.ReactNode; labelAfter?: boolean; checked?: boolean; defaultChecked?: boolean; onChange?: (on: boolean) => void }
export declare function Toggle(props: ToggleProps): React.ReactElement;
export interface BannerProps { tone?: 'ok' | 'error'; children: React.ReactNode }
export declare function Banner(props: BannerProps): React.ReactElement;
export interface TrayPopoverProps { server: string; connected?: boolean; down: string; up: string; unit?: string; downSamples?: number[]; upSamples?: number[]; active?: Array<{ name: string; pct: number; eta: string }>; altLimits?: boolean; onAltLimits?: (on: boolean) => void; onPauseAll?: () => void; onOpen?: () => void }
export declare function TrayPopover(props: TrayPopoverProps): React.ReactElement;
export interface NotificationProps { title: string; body?: string; meta?: string; time?: string; actions?: Array<{ label: string; onSelect?: () => void }> }
export declare function Notification(props: NotificationProps): React.ReactElement;
declare global { interface Window { Blackbird: { Button: typeof Button; IconButton: typeof IconButton; SegmentedControl: typeof SegmentedControl; ProgressBar: typeof ProgressBar; StatusDot: typeof StatusDot; Rate: typeof Rate; LabelChip: typeof LabelChip; SidebarItem: typeof SidebarItem; Checkbox: typeof Checkbox; TextField: typeof TextField; StatCard: typeof StatCard; Sparkline: typeof Sparkline; ContextMenu: typeof ContextMenu; TorrentRow: typeof TorrentRow; ThroughputChart: typeof ThroughputChart; Panel: typeof Panel; VolumeMeter: typeof VolumeMeter; LabelUsage: typeof LabelUsage; PieceMap: typeof PieceMap; Dialog: typeof Dialog; Dropzone: typeof Dropzone; SettingsRow: typeof SettingsRow; Toggle: typeof Toggle; Banner: typeof Banner; TrayPopover: typeof TrayPopover; Notification: typeof Notification } } }
