// Files Vite inlines as text at build time (`import text from './x.html?raw'`).
declare module '*?raw' {
  const text: string;
  export default text;
}
