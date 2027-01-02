import { liquifyArt } from './liquifyGrid';

/**
 * Artwork of the old icon pack on a 16x16 grid.
 *
 * An icon is a list of shapes separated by "|". A shape is "<fill><stroke>[width]:<geometry>".
 * Fill and stroke are one letter of PALETTE. Geometry is a path, "@cx cy r" for a circle or
 * "#x y w h [r]" for a rectangle.
 */
export const PALETTE: Record<string, string> = {
  '-': 'none',
  c: 'currentColor',
  k: 'var(--ui-old-icon-outline, #2b2d38)',
  w: '#ffffff',
  g: '#d3d7e0',
  G: '#8a90a0',
  y: '#ffd95a',
  Y: '#d9951a',
  r: '#e8413c',
  R: '#a01d1d',
  b: '#4b93f5',
  B: '#1c4fa3',
  l: '#b5dbff',
  n: '#3fb950',
  N: '#1d7231',
  o: '#ff9430',
  p: '#c069dc',
  P: '#7a2f96',
  s: '#f8cda6',
  t: '#35c4c0',
  m: '#96602f',
  h: 'rgba(255, 255, 255, 0.6)',
};

const PAGE = 'wk:M3.5 1.5h6l3 3v10h-9z|gk:M9.5 1.5v3h3z';
const LINES = '|-G:M5.5 7.5h5M5.5 9.5h5M5.5 11.5h3';
const FOLDER = 'Yk:M1.5 13.5v-10h4l1.5 2h7.5v8z|y-:M2 7h12v6H2z|-h:M2 6.5h12';
const FOLDER_OPEN = 'Yk:M1.5 13.5v-10h4l1.5 2h5.5v2|yk:M1.5 13.5l2.5-6h11l-2.5 6z';
const PLUS = '|nN:M11 9h2v2h2v2h-2v2h-2v-2H9v-2h2z';
const PICTURE = 'wk:#1.5 2.5 13 11|l-:#3 4 10 8|n-:M3 12V10l3-3 3 3 2-2 2 2v2z|y-:@10.5 6 1.2';
const LENS = 'mk:M9.5 11l1.5-1.5 4 4-1.5 1.5z|lk:@6.5 6.5 5|-h:M4 5.5q1-1.5 2.5-1.5';
const EYE = 'wk:M1 8q3.5-5 7-5t7 5q-3.5 5-7 5T1 8z|bk:@8 8 2.8|k-:@8 8 1.2|w-:@7 7 .8';
const SHACKLE = '-G2:M5 8V5.5a3 3 0 0 1 6 0V8';
const LOCK_BODY = 'yk:#2.5 7.5 11 7 1|-h:M3.5 8.5h9|k-:@8 10.5 1.1|k-:#7.5 10.5 1 2.5';
const DISK = 'bk:M1.5 1.5h11l2 2v11h-13z|gk:#4.5 1.5 6 4|k-:#8 2.5 1.5 2|wk:#3.5 8.5 9 6|-G:M5 10.5h6M5 12.5h6';
const BUST = (x: number, f: string) =>
  `${f}k:M${x - 4.5} 14.5q0-5.5 4.5-5.5t4.5 5.5z|sk:@${x} 5.5 3|m-:M${x - 3} 5q0-3.5 3-3.5t3 3.5q-3-2-6 0z`;
const SPEAKER = 'gk:M1.5 5.5h3l4-3.5v12l-4-3.5h-3z';
const PANEL = 'wk:#1.5 2.5 13 11|';
const SHEET = 'wk:#4.5 1.5 9 10|';
const SHIELD = 'bk:M8 1.5l5.5 2v4.5q0 4.5-5.5 6.5-5.5-2-5.5-6.5V3.5z|l-:M8 2.5v11q-4.5-2-4.5-5.5V4.2z';
const CLIP = 'mk:#2.5 2.5 11 12 1|w-:#4 5 8 8|gk:#5.5 1.5 5 2.5 .5';
const BUBBLE_Q = 'bk:@8 8 6.5|-h:M4 5.5q1.5-2.5 4-2.5';
const CLOCK = 'wk:@8 8 6.5|-b:@8 8 5.3|-k1.4:M8 4.5V8l2.5 1.5';
const CUBE = 'yk:M8 1.5l6 3-6 3-6-3z|ok:M2 4.5l6 3v7l-6-3z|Yk:M14 4.5l-6 3v7l6-3z';
const PEN_NIB = 'gk:M3 13l1.5-6L9 2.5 13.5 7 9 11.5z|-k:M3 13l4-4|k-:@7.5 8.5 1.1|mk:M9 2.5l1.5-1.5 4.5 4.5L13.5 7z';
const PENCIL = 'yk:M3.5 9.5l7.5-7.5 3 3-7.5 7.5z|sk:M3.5 9.5l-1.5 4.5 4.5-1.5z|k-:M2 14l.6-2 1.4 1.4z|rk:M11 2l1-1h1l2 2v1l-1 1z';
const GEAR = 'M6.5 3.2L6.6 1.1L9.4 1.1L9.5 3.2L10.3 3.6L11.9 2.2L13.8 4.1L12.4 5.7L12.8 6.5L14.9 6.6L14.9 9.4L12.8 9.5L12.4 10.3L13.8 11.9L11.9 13.8L10.3 12.4L9.5 12.8L9.4 14.9L6.6 14.9L6.5 12.8L5.7 12.4L4.1 13.8L2.2 11.9L3.6 10.3L3.2 9.5L1.1 9.4L1.1 6.6L3.2 6.5L3.6 5.7L2.2 4.1L4.1 2.2L5.7 3.6z';
const arrow = (d: string) => `bB:${d}`;
const A_R = 'M2 6h6V2.5L14 8l-6 5.5V10H2z';
const A_L = 'M14 6H8V2.5L2 8l6 5.5V10h6z';
const A_U = 'M6 14V8H2.5L8 2l5.5 6H10v6z';
const A_D = 'M6 2v6H2.5L8 14l5.5-6H10V2z';
const DIAG = 'nN:M9.5 2h4.5v4.5l-1.5-1.5-2.5 2.5-1.5-1.5L11 3.5z|nN:M6.5 14H2V9.5l1.5 1.5L6 8.5 7.5 10 5 12.5z';
const DIAG_IN = 'nN:M8.5 7.5V3l1.5 1.5L12.5 2 14 3.5 11.5 6 13 7.5z|nN:M7.5 8.5V13L6 11.5 3.5 14 2 12.5 4.5 10 3 8.5z';
const ROT_R = 'bB:M8 2.5a5.5 5.5 0 1 0 5.5 5.5h-2.5A3 3 0 1 1 8 5v2.5L12.5 3.8 8 0z';
const ROT_L = 'bB:M8 2.5a5.5 5.5 0 1 1-5.5 5.5H5A3 3 0 1 0 8 5v2.5L3.5 3.8 8 0z';
const FLIP_H = 'bk:M6 3.5v9H1z|wk:M10 3.5v9h5z|-r:M8 1v2M8 4.5v2M8 8v2M8 11.5v2';
const FLIP_V = 'bk:M3.5 6h9V1z|wk:M3.5 10h9v5z|-r:M1 8h2M4.5 8h2M8 8h2M11.5 8h2';
const KNOBS_H =
  '-G2:M1.5 4h13M1.5 8h13M1.5 12h13|bk:#3.5 2.5 3 3|nk:#9.5 6.5 3 3|ok:#5.5 10.5 3 3';
const WARN = 'yk:M8 1.5l7 12.5H1z|k-:M7.2 6h1.6l-.3 4h-1z|k-:@8 12 .9';
const CROP = '-k3:M4.5 1v10.5H15M1 4.5h10.5V15|-g1.4:M4.5 1.5v10H14.5M1.5 4.5h10v10';

export const OLD_ART: Record<string, string> = {
  // Lines and glyphs take the color of the text, so they work on any button
  X: '-c2.2:M3.5 3.5l9 9M12.5 3.5l-9 9',
  Check: '-c2.4:M2.5 8.5l3.5 3.5 7.5-8.5',
  Plus: '-c2.2:M8 2.5v11M2.5 8h11',
  Minus: '-c2.2:M2.5 8h11',
  ChevronDown: 'c-:M3 5.5h10L8 11z',
  ChevronUp: 'c-:M3 10.5h10L8 5z',
  ChevronLeft: 'c-:M10.5 3v10L5 8z',
  ChevronRight: 'c-:M5.5 3v10L11 8z',
  ChevronsLeft: 'c-:M8 3v10L2.5 8zM14 3v10L8.5 8z',
  ChevronsRight: 'c-:M8 3v10l5.5-5zM2 3v10l5.5-5z',
  Menu: '-c1.6:M2 4h12M2 8h12M2 12h12',
  MoreHorizontal: 'c-:#2 7 2.5 2.5|c-:#6.75 7 2.5 2.5|c-:#11.5 7 2.5 2.5',
  GripVertical: 'c-:#5 2 2 2|c-:#9 2 2 2|c-:#5 7 2 2|c-:#9 7 2 2|c-:#5 12 2 2|c-:#9 12 2 2',
  GripHorizontal: 'c-:#2 5 2 2|c-:#7 5 2 2|c-:#12 5 2 2|c-:#2 9 2 2|c-:#7 9 2 2|c-:#12 9 2 2',
  AlignLeft: '-c1.4:M2 3.5h12M2 6.5h7M2 9.5h12M2 12.5h7',
  AlignCenter: '-c1.4:M2 3.5h12M4.5 6.5h7M2 9.5h12M4.5 12.5h7',
  AlignRight: '-c1.4:M2 3.5h12M7 6.5h7M2 9.5h12M7 12.5h7',
  Bold: 'c-:M4 2h5q3.5 0 3.5 3 0 2-1.8 2.6Q13 8.2 13 10.7 13 14 9 14H4zM6.5 4v2.8h2q1.5 0 1.5-1.4T8.5 4zM6.5 8.8V12h2.2q1.7 0 1.7-1.6t-1.7-1.6z',
  Italic: 'c-:M6.5 2H13l-.4 1.8h-2L8.8 12.2h2l-.4 1.8H4l.4-1.8h2L8.2 3.8h-2z',
  Underline: '-c2:M4.5 2v5.5a3.5 3.5 0 0 0 7 0V2|-c1.4:M3 14h10',
  Type: 'c-:M2 2h12v4h-1.3Q12.5 3.5 9.3 3.5v8.5q0 1 1.7 1V14H5v-1q1.7 0 1.7-1V3.5Q3.5 3.5 3.3 6H2z',
  Hash: '-c1.6:M6 2L4.5 14M11.5 2L10 14M2.5 5.5h11.5M2 10.5h11.5',

  ArrowRight: arrow(A_R),
  ArrowLeft: arrow(A_L),
  ArrowUp: arrow(A_U),
  ArrowDown: arrow(A_D),
  ArrowUpRight: arrow('M5.5 2.5h8v8L11 8l-6 6-3-3 6-6z'),
  ArrowUpLeft: arrow('M10.5 2.5h-8v8L5 8l6 6 3-3-6-6z'),
  ArrowDownRight: arrow('M13.5 5.5v8h-8L8 11 2 5l3-3 6 6z'),
  ArrowDownLeft: arrow('M2.5 5.5v8h8L8 11l6-6-3-3-6 6z'),
  ArrowLeftRight: 'bB:M1.5 5.5L5.5 2v2h8v3h-8v2z|nN:M14.5 10.5L10.5 14v-2h-8V9h8V7z',
  ArrowDownToLine: 'nN:M6 1.5v5H3l5 5 5-5h-3v-5z|-k2:M2.5 14h11',
  ArrowUpToLine: 'nN:M6 14.5v-5H3l5-5 5 5h-3v5z|-k2:M2.5 2h11',
  ArrowLeftToLine: 'nN:M14.5 6h-5V3l-5 5 5 5v-3h5z|-k2:M2 2.5v11',
  ArrowRightToLine: 'nN:M1.5 6h5V3l5 5-5 5v-3h-5z|-k2:M14 2.5v11',
  Move: 'bB:M8 .8L10.8 4H9v3h3V5.2L15.2 8 12 10.8V9H9v3h1.8L8 15.2 5.2 12H7V9H4v1.8L.8 8 4 5.2V7h3V4H5.2z',
  Undo2: 'bB:M1.5 6L6.5 1.5v3H10a4.5 4.5 0 0 1 0 9H5V11h5a2 2 0 0 0 0-4H6.5v3.5z',
  Redo2: 'bB:M14.5 6L9.5 1.5v3H6a4.5 4.5 0 0 0 0 9h5V11H6a2 2 0 0 1 0-4h3.5v3.5z',
  RotateCcw: ROT_L,
  RotateCw: ROT_R,
  RefreshCw: 'nN:M2 7.5A6 6 0 0 1 12 3.3L13.5 2v5h-5l1.7-1.7A3.5 3.5 0 0 0 4.5 7.5z|nN:M14 8.5a6 6 0 0 1-10 4.2L2.5 14V9h5l-1.7 1.7a3.5 3.5 0 0 0 5.7-2.2z',
  Repeat: 'bB:M2 8V6q0-2.5 2.5-2.5H10v-2L14 4.7 10 8V6H4.5v2z|bB:M14 8v2q0 2.5-2.5 2.5H6v2L2 11.3 6 8v2h5.5V8z',
  Shuffle: '-k3:M1.5 4h2.5l6 8h2|-r1.6:M1.5 4h2.5l6 8h2|-k3:M1.5 12h2.5l6-8h2|-b1.6:M1.5 12h2.5l6-8h2|bk:M11.5 1.5L15 4l-3.5 2.5z|rk:M11.5 9.5L15 12l-3.5 2.5z',
  History: `${ROT_L}|-r1.4:M8 5.5V9h2.5`,
  Loader2: '-G2.4:M8 2.5a5.5 5.5 0 1 0 5.5 5.5|-b2.4:M8 2.5A5.5 5.5 0 0 1 13.5 8',
  Maximize: '-b2.2:M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10',
  Maximize2: DIAG,
  Expand: DIAG,
  Minimize2: DIAG_IN,
  Scaling: `${SHEET}lk:#1.5 7.5 7 7|bB:M8 3.5h4V7.5l-1.3-1.3L8 9 6.5 7.5l2.7-2.7z`,
  ExternalLink: 'wk:M7 3.5H2.5v10h10V9|bB:M8.5 1.5h6v6l-2-2-4.5 4.5L6 8l4.5-4.5z',
  LogOut: 'mk:#1.5 1.5 7 13|y-:@6.5 8 .9|rR:M7.5 6.5h3.5V4L15 8l-4 4V9.5H7.5z',

  File: PAGE,
  FileText: PAGE + LINES,
  FilePlus: PAGE + PLUS,
  FileWarning: `${PAGE}|yk:M10.5 7.5l4.5 7.5H6z|k-:#10 10 1 2.5|k-:#10 13 1 1`,
  ScrollText: 'wk:M4 2.5h9.5q-1.5 0-1.5 1.5v9.5H3.5|yk:M4 2.5q-1.5 0-1.5 1.5v9.5q0 1 1.2 1T5 13.5V4q0-1.5-1-1.5z|-G:M6.5 5.5h4M6.5 7.5h4M6.5 9.5h3',
  Folder: FOLDER,
  FolderOpen: FOLDER_OPEN,
  FolderPlus: FOLDER + PLUS,
  FolderDown: `${FOLDER}|bB:M10.5 8h2v3h2l-3 4-3-4h2z`,
  FolderClock: `${FOLDER}|wk:@11.5 11 3.5|-k:M11.5 9v2h1.5`,
  Save: DISK,
  HardDrive: 'gk:M3.5 3.5h9l2 6h-13z|Gk:#1.5 9.5 13 4|n-:@12 11.5 1|-w:M3.5 11.5h4',
  Download: 'gk:M1.5 9.5h3l1 2h5l1-2h3v5h-13z|nN:M6.5 1.5v4H3.5L8 10l4.5-4.5h-3v-4z',
  Upload: 'gk:M1.5 9.5h3l1 2h5l1-2h3v5h-13z|bB:M6.5 9.5v-4H3.5L8 1l4.5 4.5h-3v4z',
  Printer: 'wk:#4.5 1.5 7 5|gk:#1.5 5.5 13 6 1|wk:#4.5 9.5 7 5|-G:M6 11.5h4M6 13h4|n-:@12.5 7.5 .8',
  Copy: `wk:#2.5 1.5 8 10|-G:M4.5 4h4M4.5 6h4|wk:#5.5 4.5 8 10|-b:M7.5 7h4M7.5 9h4M7.5 11h4`,
  CopyPlus: `wk:#2.5 1.5 8 10|wk:#5.5 4.5 8 10|nN:M8.5 6.5h2v2h2v2h-2v2h-2v-2h-2v-2h2z`,
  Clipboard: CLIP,
  ClipboardPaste: 'mk:#1.5 2.5 10 12 1|gk:#4 1.5 5 2.5 .5|wk:#6.5 6.5 8 8|-b:M8 9h5M8 11h5M8 13h3',
  ClipboardCheck: `${CLIP}|-n2:M5.5 9l2 2 3.5-4`,
  Trash2: 'gk:M3.5 5.5h9l-1 9h-7z|-G:M6 7.5l.4 5M8 7.5v5M10 7.5l-.4 5|gk:#2.5 3.5 11 2|-k:M6 3.5v-2h4v2',
  Scissors: '-k3:M5 10L11.5 1.5M11 10L4.5 1.5|-g1.4:M5 10L11.5 1.5M11 10L4.5 1.5|-r2:@4 12 2|-r2:@12 12 2',
  Tag: 'yk:M1.5 1.5h6l7 7-6 6-7-7z|wk:@4.5 4.5 1.2',
  Bookmark: 'rk:M4 1.5h8v13l-4-3.5-4 3.5z|-h:M5.5 3v8',
  BookmarkPlus: 'rk:M3 1.5h8v13L7 11l-4 3.5z|nN:M11 6h2v2h2v2h-2v2h-2v-2H9V8h2z',
  BookOpen: 'Bk:#1 3.5 14 10|wk:M8 4Q5 1.5 2 2.5v10q3-1 6 1 3-2 6-1v-10Q11 1.5 8 4z|-G:M8 4v9.5M4 5.5l2.5 .5M4 8l2.5 .5M12 5.5L9.5 6M12 8l-2.5 .5',
  Library: 'rk:#1.5 2.5 3.5 12|bk:#5 1.5 3.5 13|nk:M9 4l3-1 3 10.5-3 1z|-y:M2 5h2.5M5.5 4H8',
  SwatchBook: 'rk:#1.5 1.5 5 13 1|yk:M6.5 6l4-4 3.5 3.5-7.5 8z|nk:M14.5 9.5v5H6l5-5z|w-:@4 12 1',

  Search: LENS,
  ZoomIn: `${LENS}|-B1.6:M6.5 4v5M4 6.5h5`,
  ZoomOut: `${LENS}|-B1.6:M4 6.5h5`,
  Eye: EYE,
  EyeOff: `${EYE}|-k3.4:M3 14L13 2|-r1.8:M3 14L13 2`,
  Lock: `${SHACKLE}|${LOCK_BODY}`,
  Unlock: `-G2:M9 8V5a2.8 2.8 0 0 1 5.5 0v1|yk:#1.5 7.5 11 7 1|-h:M2.5 8.5h9|k-:@7 10.5 1.1|k-:#6.5 10.5 1 2.5`,
  Settings: `gk:${GEAR}|bk:@8 8 2.5`,
  Settings2: '-G2:M2 5h12M2 11h12|bk:@5 5 2.2|ok:@11 11 2.2',
  Sliders: '-G2:M4 1.5v13M8 1.5v13M12 1.5v13|bk:#2.5 3.5 3 3|nk:#6.5 9.5 3 3|ok:#10.5 5.5 3 3',
  SlidersHorizontal: KNOBS_H,
  Wrench: 'gk:M10 1.5a4 4 0 0 0-3.5 5.5l-5 5a1.7 1.7 0 0 0 2.5 2.5l5-5A4 4 0 0 0 14.5 5l-2.5 2-2.5-.5L9 4z',
  HelpCircle: `${BUBBLE_Q}|-w1.8:M6 6.2q0-2 2-2t2 1.8q0 1.2-2 2.5v.8|w-:@8 11.5 1.1`,
  Info: `${BUBBLE_Q}|w-:@8 4.7 1.2|w-:#7 7 2 5`,
  AlertTriangle: WARN,
  CheckCircle2: 'nk:@8 8 6.5|-w2:M4.5 8.2l2.5 2.5 4.5-5',
  Ban: 'wk:@8 8 6.5|-r2.4:@8 8 5.2|-r2.4:M4.5 4.5l7 7',
  Bug: '-k:M3 5L1.5 3.5M13 5l1.5-1.5M3 9H1M13 9h2M3.5 12L2 14M12.5 12l1.5 2|rk:M4 6h8v4q0 4.5-4 4.5T4 10z|kk:M5 6q0-3 3-3t3 3z|-k:M8 6v8.5|k-:@6 9 .8|k-:@10 9 .8',
  Shield: SHIELD,
  ShieldAlert: `${SHIELD}|y-:#7 4.5 2 5|y-:@8 11.5 1.1`,
  Power: 'rk:@8 8 6.5|-w1.6:M5.5 5.5a3.5 3.5 0 1 0 5 0M8 3.5V8',
  Zap: 'yk:M9.5 1L3 9h4l-1.5 6L13 6.5H8.5z',
  Lightbulb: 'yk:M5.5 10.5Q3 8.5 3 6a5 5 0 0 1 10 0q0 2.5-2.5 4.5z|gk:#5.5 10.5 5 3|-k:M6.5 15h3M5.5 12h5|-h1.4:M5 6q0-2.5 2.5-3',
  Sparkles: 'yk:M6.5 2.5L8 7l4.5 1.5L8 10l-1.5 4.5L5 10 .5 8.5 5 7z|ok:M12.5 .8l.8 2 2 .7-2 .8-.8 2-.8-2-2-.8 2-.7z',
  Star: 'yk:M8 1l2.2 4.6 5 .6-3.7 3.5 1 5L8 12.2l-4.5 2.5 1-5L.8 6.2l5-.6z',
  Sun: '-Y1.6:M8 0v3M8 13v3M0 8h3M13 8h3M2.3 2.3l2 2M11.7 11.7l2 2M13.7 2.3l-2 2M4.3 11.7l-2 2|yk:@8 8 3.7',
  Moon: 'yk:M10 1.5A6.7 6.7 0 1 0 14.5 10 5.5 5.5 0 0 1 10 1.5z',
  Clock: CLOCK,
  Compass: 'gk:@8 8 6.7|w-:@8 8 5|rk:M11.5 4.5L9 9 7 7z|bk:M4.5 11.5L7 7l2 2z',
  Gauge: 'wk:M1.5 11a6.5 6.5 0 0 1 13 0v1.5h-13z|-n1.6:M3.5 10A4.5 4.5 0 0 1 6 6.5|-y1.6:M6.5 6.3q1.5-.6 3 0|-r1.6:M10 6.5q2 1 2.5 3.5|-k1.4:M8 11.5l2.5-4|k-:@8 11.5 1.3',
  Globe: 'bk:@8 8 6.5|n-:M4 3.5l3.5-1 1.5 2-2 2.5-2 .5-1 2-2-2q0-2.5 2-4zM9 8l3.5 .5 1 1.5-2.5 3.5-1.5-1.5z|-h:M3.5 5.5Q5 3 7.5 2.8',
  Keyboard: 'gk:#.5 4.5 15 8 1|w-:#2 6 2 1.5|w-:#5 6 2 1.5|w-:#8 6 2 1.5|w-:#11 6 3 1.5|w-:#2 8.2 3 1.5|w-:#6 8.2 2 1.5|w-:#9 8.2 2 1.5|w-:#12 8.2 2 1.5|w-:#4 10.4 8 1.3',
  Monitor: 'gk:#1.5 1.5 13 10 1|b-:#3 3 10 7|-h:M4 5l2-1.5|gk:M6 11.5h4l1 3H5z',
  Smartphone: 'Gk:#4.5 1.5 7 13 1|l-:#5.5 3.5 5 7.5|w-:@8 12.7 .9',
  Cpu: '-Y1.4:M5 1v14M8 1v14M11 1v14M1 5h14M1 8h14M1 11h14|Nk:#3.5 3.5 9 9|g-:#6 6 4 4',
  MemoryStick: 'nk:#.5 4.5 15 6|k-:#2.5 6 3 3|k-:#6.5 6 3 3|k-:#10.5 6 3 3|-Y1.8:M2 11.5h1.5M5 11.5h1.5M8 11.5h1.5M11 11.5h1.5',
  Wifi: '-b2:M1.5 6.5q6.5-5.5 13 0|-b2:M4 9.3q4-3.3 8 0|Bk:@8 12.5 1.5',
  Radio: '-b1.6:M4 4q-3 4 0 8M12 4q3 4 0 8|rk:@8 8 2.5',

  Camera: 'Gk:M1.5 4.5h3l1.5-2h4l1.5 2h3v9h-13z|lk:@8 8.8 3.2|-h1.2:M6.3 8.5q.3-1.3 1.5-1.5|r-:@13 6.3 .7',
  Video: 'Gk:#1.5 4.5 9 8 1|bk:M10.5 8l4-3v7.5l-4-3z|r-:@4 7 1.2',
  Film: 'Gk:#2.5 1.5 11 13|w-:#5.5 2.5 5 5|w-:#5.5 8.5 5 5|w-:#3.3 3 1.3 1.5|w-:#3.3 6 1.3 1.5|w-:#3.3 9 1.3 1.5|w-:#3.3 12 1.3 1.5|w-:#11.5 3 1.3 1.5|w-:#11.5 6 1.3 1.5|w-:#11.5 9 1.3 1.5|w-:#11.5 12 1.3 1.5',
  Image: PICTURE,
  ImagePlus: PICTURE + PLUS,
  Images: 'gk:#3.5 1.5 11 9|wk:#1.5 4.5 11 10|l-:#3 6 8 7|n-:M3 13v-2l2.5-2.5 2.5 2.5 1.5-1.5 1.5 1.5v2z|y-:@9 7.5 1',
  Play: 'nN:M4 2l10 6-10 6z',
  Pause: 'bB:#3.5 2.5 3.5 11|bB:#9.5 2.5 3.5 11',
  SkipBack: 'bB:M13.5 2.5v11L5.5 8z|bB:#2.5 2.5 2 11',
  Music: 'bk:M5.5 3l8-1.5v9.5H12V5L7 6v7H5.5z|bk:@4.5 13 2|bk:@11 11.5 2',
  Volume2: `${SPEAKER}|-b1.6:M10.5 5.5q2 2.5 0 5M12.5 3.5q3.5 4.5 0 9`,
  VolumeX: `${SPEAKER}|-r1.8:M10.5 6l4 4M14.5 6l-4 4`,
  Disc: 'gk:@8 8 6.5|l-:M8 8L3.5 4a6 6 0 0 1 4-2z|y-:M8 8l4.5 4a6 6 0 0 1-4 2z|wk:@8 8 1.8',
  Send: 'lk:M1 7.5L15 1.5 11 14 7.5 9.5z|bk:M7.5 9.5L15 1.5 6.5 14z',
  Share2: '-k1.6:M12 3.5L4 8l8 4.5|bk:@12 3.5 2.2|nk:@4 8 2.2|ok:@12 12.5 2.2',
  Link2: '-k3.6:M7 5H4.5a3 3 0 0 0 0 6H7M9 5h2.5a3 3 0 0 1 0 6H9M5.5 8h5|-g1.8:M7 5H4.5a3 3 0 0 0 0 6H7M9 5h2.5a3 3 0 0 1 0 6H9M5.5 8h5',
  Unlink2: '-k3.6:M6 5H4.5a3 3 0 0 0 0 6H6M10 5h1.5a3 3 0 0 1 0 6H10|-g1.8:M6 5H4.5a3 3 0 0 0 0 6H6M10 5h1.5a3 3 0 0 1 0 6H10|-r1.4:M8 1.5v3M8 11.5v3',
  MessageSquare: 'wk:M1.5 2.5h13v8.5H7l-3 3.5V11H1.5z|-G:M4 5.5h8M4 8h5',

  User: BUST(8, 'b'),
  UserX: `${BUST(6.5, 'b')}|-r2:M10.5 2l4 4M14.5 2l-4 4`,
  Users: `${BUST(10.5, 'n')}|${BUST(5.5, 'b')}`,
  PersonStanding: 'sk:@8 3 2|bk:M5.5 5.5h5l3 4-1.2 1-2.3-2.5v6.5H8.5V11h-1v3.5H6V8L3.7 10.5l-1.2-1z',
  Baby: 'sk:@8 8 6.5|-m1.4:M7 2.5q2 0 1.5 2|k-:@5.5 7.5 1|k-:@10.5 7.5 1|-R1.2:M5.5 10.5q2.5 2 5 0',
  Smile: 'yk:@8 8 6.5|k-:@5.8 6.3 1|k-:@10.2 6.3 1|-k1.3:M4.5 9.5q3.5 3.5 7 0',
  Mars: '-k3.6:@6.5 9.5 3.8|-k3.6:M9.5 6.5l4-4M10 2.5h3.5V6|-b1.8:@6.5 9.5 3.8|-b1.8:M9.5 6.5l4-4M10 2.5h3.5V6',
  Venus: '-k3.6:@8 5.5 3.8|-k3.6:M8 9.5v5M5.5 12h5|-p1.8:@8 5.5 3.8|-p1.8:M8 9.5v5M5.5 12h5',
  BicepsFlexed: 'sk:M3 1.5h3.5l.5 2-1.5 1.5v3q1.5-2 4-2 5.5 0 5.5 4.5 0 4-6 4T1.5 11Q1.5 6 3 1.5z|-m:M6 9.5q1.5 1.5 3.5 1',
  Bone: 'wk:M4.5 13.8A1.9 1.9 0 0 1 2.2 11.5 1.9 1.9 0 0 1 4 8.5l1 .2L8.7 5l-.2-1a1.9 1.9 0 0 1 3-1.8 1.9 1.9 0 0 1 2.3 2.3 1.9 1.9 0 0 1-1.8 3l-1-.2L7.3 11l.2 1a1.9 1.9 0 0 1-3 1.8z',
  Weight: 'Gk:M4 5.5h8l2.5 9h-13z|-k2.6:@8 3.7 1.8|-g1:@8 3.7 1.8|-w1.2:M5.5 11h5',
  Scale: '-k1.8:M8 2v12M4 14.5h8M2.5 4.5h11|yk:M.8 9h4.4q0 2.5-2.2 2.5T.8 9z|yk:M10.8 9h4.4q0 2.5-2.2 2.5T10.8 9z|-k:M3 4.5L1 9M3 4.5L5 9M13 4.5L11 9M13 4.5L15 9',

  Pencil: PENCIL,
  PencilLine: `${PENCIL}|-b1.6:M8 14.5h7`,
  Paintbrush: 'mk:M7 7l6-6 2 2-6 6z|gk:M5.5 8.5L7 7l2 2-1.5 1.5z|rk:M5.5 8.5l2 2Q7.5 14.5 1.5 14.5 3 13 3 11.5 3.2 9 5.5 8.5z|-h:M4 12q0-1.8 1.5-2.3',
  Eraser: 'wk:M1.5 11l4-4.5 5 3.5-3.5 4.5H4z|pk:M5.5 6.5L10 1.5l4.5 3.5-4 5z|-h:M7.5 6l3-3.3',
  PaintBucket: 'gk:M2 8l6-6 6 6-6 6z|-k:M8 2q-3-2-3 2v3|b-:M3.5 8.5h10L8 13.3z|bB:M14.5 9q1.5 2.5 1 4-1 1.5-2 0-.5-1.5 1-4z',
  PaintRoller: 'rk:#1.5 1.5 11 5 1|-h:M3 3h8|-k1.6:M12.5 4h2v4H8v2|yk:#6.5 9.5 3 5.5',
  Palette: 'yk:M8 1.5q6.5 0 6.5 5.5 0 3.5-3.5 3-2-.3-1.5 1.5.8 3-1.5 3-6.5 0-6.5-6.5T8 1.5z|r-:@5 5 1.3|b-:@9 4 1.3|n-:@4 9 1.3|p-:@12 6.5 1.2',
  Pipette: 'kk:M9 3.5l1-1q2-2 3.5-.5t-.5 3.5l-1 1z|kk:M7.5 4l4.5 4.5-1.2 1L6.3 5z|lk:M7.5 6l2.5 2.5-5 5-2 .5-1 1-1-1 1-1 .5-2z|b-:M5 10.5h3l-3.5 3-1.5 .3z',
  Feather: 'lk:M3.5 12.5Q2 5 9 2.5q3-1 5.5-1Q14.5 8 11 10.5q-3 2-7.5 2z|-B:M1.5 14.5L11 5M5 10V7M7.5 8.5h3',
  PenTool: PEN_NIB,
  Droplet: 'bk:M8 1.5q5 5.5 5 8.5a5 5 0 0 1-10 0q0-3 5-8.5z|-h1.4:M5 10q0 2 2 2.8',
  Droplets: 'bk:M6 1.5q4.5 5 4.5 7.7a4.5 4.5 0 0 1-9 0q0-2.7 4.5-7.7z|lk:M12 7.5q3 3.2 3 4.7a3 3 0 0 1-6 0q0-1.5 3-4.7z|-h1.4:M3.5 9q0 2 1.5 2.5',
  Waves: '-b2:M1 4.5q2-2.5 4.5 0t4.5 0 5 0|-t2:M1 8.5Q3 6 5.5 8.5t4.5 0 5 0|-B2:M1 12.5q2-2.5 4.5 0t4.5 0 5 0',
  Stamp: 'mk:M6 1.5h4l1 2.5-1.5 3v2h4v3h-11v-3h4V7L5 4z|-r2:M2.5 14h11',
  Wand2: '-k3.4:M2 14l8-8|-m1.8:M2 14l8-8|yk:M11 1l.9 2.6 2.6.9-2.6.9L11 8l-.9-2.6-2.6-.9 2.6-.9z|o-:@4.5 4 1.1|b-:@13.5 10 1.1',
  Lasso: '-k3:M6 11Q1.5 10 1.5 6.5q0-4 6.5-4t6.5 4q0 4-6.5 4H6q-2 .5-1.5 2t3 2|-Y1.5:M6 11Q1.5 10 1.5 6.5q0-4 6.5-4t6.5 4q0 4-6.5 4H6q-2 .5-1.5 2t3 2',
  Ruler: 'yk:M1.5 10.5l9-9 4 4-9 9z|-k:M4 8l1.5 1.5M6 6l2 2M8 4l1.5 1.5M10 2.5l1 1',
  MousePointer2: 'wk:M4 1.5l9 8.5H8.7l2.3 4.3-2 1L6.7 11 4 13.5z',
  Hand: 'wk:M4.5 9V4q0-1 1-1t1 1V2.5q0-1 1-1t1 1V3q0-1 1-1t1 1v1.5q0-1 1-1t1 1V10q0 4.5-4 4.5-3 0-4.5-2.5L1.5 9q0-1.5 1.5-1z|-G:M6.5 4v4M8.5 3v5M10.5 4.5V8',
  Magnet: 'rk:M2 1.5h4V9q0 2 2 2t2-2V1.5h4V9q0 5.5-6 5.5T2 9z|wk:#2 1.5 4 3|wk:#10 1.5 4 3',
  Pin: 'rk:M5 1.5h6l-1 2v3l2.5 2.5v1h-9V9L6 6.5v-3z|-k1.4:M8 10v5|-h:M7 3v4',
  PinOff: 'gk:M5 1.5h6l-1 2v3l2.5 2.5v1h-9V9L6 6.5v-3z|-k1.4:M8 10v5|-r1.8:M2 14L14 2',
  Crop: CROP,
  Frame: '-k3:M4 1v14M12 1v14M1 4h14M1 12h14|-Y1.4:M4 1.5v13M12 1.5v13M1.5 4h13M1.5 12h13|l-:#5.5 5.5 5 5',
  Crosshair: '-k1.2:M8 .5v5M8 10.5v5M.5 8h5M10.5 8h5|-r1.6:@8 8 4.5|r-:@8 8 1',
  Focus: '-k1.8:M1.5 5V1.5H5M11 1.5h3.5V5M14.5 11v3.5H11M5 14.5H1.5V11|rk:@8 8 2.5',

  Circle: 'lB:@8 8 6',
  CircleDot: 'lB:@8 8 6.3|B-:@8 8 2.7',
  Diamond: 'lB:M8 1.5L14.5 8 8 14.5 1.5 8z',
  Square: 'lB:#2.5 2.5 11 11',
  SquareDashed: '-c1.4:M2.5 5V2.5H5M7 2.5h2M11 2.5h2.5V5M13.5 7v2M13.5 11v2.5H11M9 13.5H7M5 13.5H2.5V11M2.5 9V7',
  BoxSelect: 'l-:#2.5 2.5 11 11|-B1.4:M2.5 5V2.5H5M7 2.5h2M11 2.5h2.5V5M13.5 7v2M13.5 11v2.5H11M9 13.5H7M5 13.5H2.5V11M2.5 9V7',
  Shapes: 'rk:M8 1l3.5 5.5h-7z|bk:#1.5 8.5 5.5 6|nk:@11.5 11.5 3',
  Spline: '-k3:M3.5 12Q4 4 12.5 3.5|-b1.6:M3.5 12Q4 4 12.5 3.5|wk:#1.5 10.5 4 4|wk:#10.5 1.5 4 4',
  Combine: 'bk:#1.5 1.5 8 8|bk:#6.5 6.5 8 8|b-:#6 6 3 3',
  SquaresIntersect: 'wk:#1.5 1.5 9 9|wk:#5.5 5.5 9 9|bk:#5.5 5.5 5 5',
  SquareSplitHorizontal: 'lk:M7 2.5H1.5v11H7z|wk:M9 2.5h5.5v11H9z|-r:M8 1v14',
  Contrast: 'wk:@8 8 6.5|k-:M8 1.5a6.5 6.5 0 0 1 0 13z',
  Blend: 'rk:@6 6 4.5|bk:@10 10 4.5|p-:M6.5 10.3A4 4 0 0 1 10 6a4 4 0 0 1-3.5 4.3z',
  BringToFront: 'gk:#1.5 1.5 6 6|gk:#8.5 8.5 6 6|bk:#4.5 4.5 7 7',
  SendToBack: 'bk:#4.5 4.5 7 7|gk:#1.5 1.5 6 6|gk:#8.5 8.5 6 6',
  FlipHorizontal: FLIP_H,
  FlipHorizontal2: FLIP_H,
  FlipVertical: FLIP_V,
  FlipVertical2: FLIP_V,
  Box: CUBE,
  Boxes: 'yk:M8 .8l3.3 1.7L8 4.2 4.7 2.5z|ok:M4.7 2.5L8 4.2v3.5L4.7 6z|Yk:M11.3 2.5L8 4.2v3.5L11.3 6z|yk:M4.3 7.3L7.5 9l-3.2 1.7L1 9z|ok:M1 9l3.3 1.7v3.8L1 12.8z|Yk:M7.5 9l-3.2 1.7v3.8l3.2-1.7z|yk:M11.7 7.3L15 9l-3.3 1.7L8.5 9z|ok:M8.5 9l3.2 1.7v3.8l-3.2-1.7z|Yk:M15 9l-3.3 1.7v3.8l3.3-1.7z',
  Layers: 'nk:M8 8.5l6.5 3-6.5 3-6.5-3z|yk:M8 5l6.5 3L8 11 1.5 8z|bk:M8 1.5l6.5 3-6.5 3-6.5-3z',

  House: 'wk:M3.5 7.5h9v6.5h-9z|rk:M1.5 8L8 2l6.5 6z|mk:M6.5 10h3v4h-3z',
  LayoutGrid: 'rk:#1.5 1.5 5.5 5.5|nk:#9 1.5 5.5 5.5|bk:#1.5 9 5.5 5.5|yk:#9 9 5.5 5.5',
  Grid2x2: 'wk:#1.5 1.5 13 13|-k:M8 1.5v13M1.5 8h13',
  Grid3x3: 'wk:#1.5 1.5 13 13|-b:M6 2v12M10 2v12M2 6h12M2 10h12',
  Grid3X3: 'wk:#1.5 1.5 13 13|-b:M6 2v12M10 2v12M2 6h12M2 10h12',
  List: '-c1.4:M6 3.5h8.5M6 8h8.5M6 12.5h8.5|bk:#1.5 2 3 3|bk:#1.5 6.5 3 3|bk:#1.5 11 3 3',
  Columns2: `${PANEL}b-:#2 3 12 2|-k:M8 5v8.5`,
  Columns3: `${PANEL}b-:#2 3 12 2|-k:M5.8 5v8.5M10.2 5v8.5`,
  Rows3: `${PANEL}b-:#2 3 12 2|-k:M2 7.5h12M2 10.5h12`,
  PanelTop: `${PANEL}bk:#1.5 2.5 13 4`,
  PanelBottom: `${PANEL}bk:#1.5 9.5 13 4`,
  PanelLeft: `${PANEL}bk:#1.5 2.5 5 11`,
  PanelRight: `${PANEL}bk:#9.5 2.5 5 11`,
  PanelLeftClose: `${PANEL}bk:#1.5 2.5 5 11|k-:M12.5 5v6l-3.5-3z`,
  PanelLeftOpen: `${PANEL}bk:#1.5 2.5 5 11|k-:M9 5v6l3.5-3z`,
  PanelRightClose: `${PANEL}bk:#9.5 2.5 5 11|k-:M3.5 5v6L7 8z`,

  // Icons of the app itself
  Liquify: 'wk:#1.5 1.5 13 13|-b1.4:M2 9q4 3.5 12 0M2 5q5-2 12 1|-p1.4:M5.5 2q3 5 0 12M10 2q3 5 0 12',
  // In the colors of Frame
  ...liquifyArt(({ lines, cell }) => `l-:${cell}|-k3:${lines}|-Y1.4:${lines}`, 16, 4),
  PrimitiveCube: CUBE,
  PrimitiveSphere: 'bk:@8 8 6|l-:@6 5.5 2.2|w-:@5.5 5 .9',
  PrimitiveCapsule: 'nk:#4.5 1.5 7 13 3.5|-h1.8:M6.7 4.5v6',
  PrimitiveCylinder: 'pk:M3 4v8q0 2.2 5 2.2t5-2.2V4z|gk:M3 4q0-2 5-2t5 2-5 2-5-2z|-h1.6:M5 7.5v4.5',
  PrimitivePyramid: 'yk:M8 1.5L8 14.5 1.5 11.5z|Yk:M8 1.5l6.5 10-6.5 3z',
  Symmetry: 'bk:M6 3.5q-4.5 1-4.5 4.5T6 12.5z|lk:M10 3.5q4.5 1 4.5 4.5t-4.5 4.5z|-r1.4:M8 1v2.5M8 5.5v2M8 9v2M8 12.5v2.5',
  ClipLayer: 'l-:#7 1.5 7.5 6|bB:M2 1.5h3v6.5h4V5l5.5 4.5L9 14v-3H2z',
  LayerMask: 'Gk:#1.5 2.5 13 11|w-:@8 8 3.2',
  AlphaLock: 'wk:#1.5 1.5 13 13|g-:#2 2 6 6|g-:#8 8 6 6|-k2.6:M6 8V6.5a2 2 0 0 1 4 0V8|yk:#4.5 7.5 7 5.5 .5|k-:@8 10.2 1',
};
