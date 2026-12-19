import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke, isTauri, convertFileSrc } from "@tauri-apps/api/core";
import { Images, Clock3, Users, MapPin, Sparkles, Heart, FolderHeart, Copy, HardDrive, Settings, Search, Plus, LayoutGrid, List, ChevronDown, ImagePlus, ShieldCheck, RefreshCw, Film, ImageOff, Trash2, Play, X, ExternalLink, ChevronLeft, ChevronRight } from "lucide-react";

type Source = { id: string; name: string; source_type: string; root_path: string; status: string };
type Stats = { assets: number; sources: number };
type Asset = { id: string; filename: string; captured_at: string | null; width: number | null; height: number | null; thumbnail_path: string | null; duration_seconds: number | null; sort_date: string | null; date_source: string | null; media_type: string };
type AssetFile = { url: string; media_type: string; mime_type: string };
type AssetPage = { items: Asset[]; total: number };
const PAGE_SIZE = 200;
type ScanResult = { discovered: number; indexed: number; skipped: number; errors: number };
const nav = [
  { label: "Library", icon: Images }, { label: "Timeline", icon: Clock3 },
  { label: "People", icon: Users }, { label: "Places", icon: MapPin },
  { label: "Memories", icon: Sparkles }, { label: "Favorites", icon: Heart },
  { label: "Albums", icon: FolderHeart }, { label: "Duplicates", icon: Copy },
];
function Thumb({ asset }: { asset: Asset }) {
  const [failed, setFailed] = useState(false);
  useEffect(() => setFailed(false), [asset.thumbnail_path]);
  if (!asset.thumbnail_path || failed) {
    const Icon = asset.media_type === "video" ? Film : ImageOff;
    return <div className="thumb-placeholder"><Icon size={28}/><small>{asset.filename}</small></div>;
  }
  return <img src={convertFileSrc(asset.thumbnail_path)} alt={asset.filename} loading="lazy" onError={() => setFailed(true)}/>;
}
type Grain = "day" | "week" | "month" | "year";
const GRAINS: { id: Grain; label: string }[] = [{ id: "day", label: "Day" }, { id: "week", label: "Week" }, { id: "month", label: "Month" }, { id: "year", label: "Year" }];
type DateGroup = { key: string; label: string; items: Asset[] };

const dayNumber = (y: number, m: number, d: number) => Math.floor(Date.UTC(y, m - 1, d) / 86400000);
const fromDayNumber = (n: number) => { const t = new Date(n * 86400000); return { y: t.getUTCFullYear(), m: t.getUTCMonth() + 1, d: t.getUTCDate() }; };
const fmt = (y: number, m: number, d: number, o: Intl.DateTimeFormatOptions) => new Date(y, m - 1, d).toLocaleDateString(undefined, o);

/** Weeks run Monday to Sunday. */
function weekStart(y: number, m: number, d: number): number {
  const n = dayNumber(y, m, d);
  return n - ((n + 3) % 7); // 1970-01-01 was a Thursday
}

function groupInfo(sortDate: string | null, grain: Grain, now: Date): { key: string; label: string } {
  const m = /^(\d{4})[-:](\d{2})[-:](\d{2})/.exec(sortDate ?? "");
  const y = m ? Number(m[1]) : 0, mo = m ? Number(m[2]) : 0, d = m ? Number(m[3]) : 0;
  if (!(y >= 1900 && mo >= 1 && mo <= 12 && d >= 1 && d <= 31)) return { key: "unknown", label: "Unknown date" };
  const today = dayNumber(now.getFullYear(), now.getMonth() + 1, now.getDate());
  const thisYear = now.getFullYear();
  if (grain === "year") return { key: String(y), label: String(y) };
  if (grain === "month") return { key: `${y}-${mo}`, label: fmt(y, mo, 1, { month: "long", year: "numeric" }) };
  if (grain === "week") {
    const start = weekStart(y, mo, d), s = fromDayNumber(start), e = fromDayNumber(start + 6);
    let label: string;
    if (start === weekStart(now.getFullYear(), now.getMonth() + 1, now.getDate())) label = "This week";
    else if (start === weekStart(now.getFullYear(), now.getMonth() + 1, now.getDate()) - 7) label = "Last week";
    else if (s.y === e.y && s.m === e.m) label = `${fmt(s.y, s.m, s.d, { month: "short", day: "numeric" })} – ${e.d}, ${s.y}`;
    else if (s.y === e.y) label = `${fmt(s.y, s.m, s.d, { month: "short", day: "numeric" })} – ${fmt(e.y, e.m, e.d, { month: "short", day: "numeric" })}, ${s.y}`;
    else label = `${fmt(s.y, s.m, s.d, { month: "short", day: "numeric", year: "numeric" })} – ${fmt(e.y, e.m, e.d, { month: "short", day: "numeric", year: "numeric" })}`;
    return { key: String(start), label };
  }
  const n = dayNumber(y, mo, d);
  const label = n === today ? "Today" : n === today - 1 ? "Yesterday"
    : fmt(y, mo, d, y === thisYear ? { weekday: "short", month: "short", day: "numeric" } : { weekday: "short", month: "short", day: "numeric", year: "numeric" });
  return { key: String(n), label };
}

/** Splits an already newest-first list into sections. Items with no usable date go last. */
function groupAssets(assets: Asset[], grain: Grain): DateGroup[] {
  const now = new Date();
  const groups: DateGroup[] = [];
  for (const asset of assets) {
    const info = groupInfo(asset.sort_date, grain, now);
    let group = groups[groups.length - 1];
    if (!group || group.key !== info.key) { group = { ...info, items: [] }; groups.push(group); }
    group.items.push(asset);
  }
  return groups;
}
function formatDuration(seconds: number | null): string {
  if (seconds === null) return "";
  const total = Math.max(0, Math.round(seconds));
  const h = Math.floor(total / 3600), m = Math.floor((total % 3600) / 60), s = total % 60;
  return h ? `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}` : `${m}:${String(s).padStart(2, "0")}`;
}
function Viewer({ asset, position, total, onClose, onPrev, onNext }: { asset: Asset; position: number; total: number; onClose: () => void; onPrev: (() => void) | null; onNext: (() => void) | null }) {
  const [file, setFile] = useState<AssetFile | null>(null);
  const [problem, setProblem] = useState("");
  const isVideo = asset.media_type === "video";
  useEffect(() => {
    let live = true;
    setFile(null); setProblem("");
    invoke<AssetFile>("asset_file", { assetId: asset.id }).then(f => { if (live) setFile(f); }, e => { if (live) setProblem(String(e)); });
    return () => { live = false; };
  }, [asset.id]);
  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if ((e.target as HTMLElement | null)?.tagName === "VIDEO") return; // let the player keep its own arrow keys
      if (e.key === "ArrowLeft" && onPrev) { e.preventDefault(); onPrev(); }
      else if (e.key === "ArrowRight" && onNext) { e.preventDefault(); onNext(); }
      else if (e.key.toLowerCase() === "f") {
        try { if (document.fullscreenElement) void document.exitFullscreen(); else void document.documentElement.requestFullscreen(); } catch { /* not supported here */ }
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onPrev, onNext]);
  const openExternally = () => invoke("open_asset_externally", { assetId: asset.id }).catch(e => setProblem(String(e)));
  return <div className="viewer" role="dialog" aria-modal="true" aria-label={asset.filename} onClick={onClose}>
    <div className="viewer-bar" onClick={e => e.stopPropagation()}>
      <div className="viewer-title"><b>{asset.filename}</b><small>{asset.sort_date ? asset.sort_date.slice(0, 16).replace("T", " ") : ""} · {position + 1} of {total.toLocaleString()}</small></div>
      <button className="secondary-button" onClick={openExternally} title="Open in default app"><ExternalLink size={15}/></button>
      <button className="secondary-button" onClick={onClose} title="Close (Esc)"><X size={15}/></button></div>
    <div className="viewer-stage">
      {problem ? <div className="viewer-problem" onClick={e => e.stopPropagation()}><p>{problem}</p>{file && <button className="primary-button" onClick={openExternally}>Open in default app</button>}</div>
        : !file ? <div className="viewer-problem"><p>Opening…</p></div>
        : isVideo ? <video key={file.url} src={file.url} controls autoPlay playsInline onClick={e => e.stopPropagation()}
            onError={() => setProblem("This video's format can't be played inside Lumen.")}/>
        : <img key={file.url} src={file.url} alt={asset.filename} onClick={e => e.stopPropagation()}
            onError={e => { if (asset.thumbnail_path) e.currentTarget.src = convertFileSrc(asset.thumbnail_path); else setProblem("This image can't be displayed."); }}/>}
    </div>
    {onPrev && <button className="viewer-nav prev" title="Previous (←)" aria-label="Previous" onClick={e => { e.stopPropagation(); onPrev(); }}><ChevronLeft size={28}/></button>}
    {onNext && <button className="viewer-nav next" title="Next (→)" aria-label="Next" onClick={e => { e.stopPropagation(); onNext(); }}><ChevronRight size={28}/></button>}
  </div>;
}
function savedGrain(): Grain {
  try { const g = localStorage.getItem("lumen.grain"); return g === "week" || g === "month" || g === "year" ? g : "day"; } catch { return "day"; }
}
function savedView(): "grid" | "list" {
  try { return localStorage.getItem("lumen.view") === "list" ? "list" : "grid"; } catch { return "grid"; }
}
export default function App() {
  const [active, setActive] = useState("Library");
  const [sources, setSources] = useState<Source[]>([]);
  const [stats, setStats] = useState<Stats>({ assets: 0, sources: 0 });
  const [assets, setAssets] = useState<Asset[]>([]);
  const [scanning, setScanning] = useState(false);
  const [scanMessage, setScanMessage] = useState("");
  const [query, setQuery] = useState("");
  const [error, setError] = useState("");
  const native = isTauri();

  const [total, setTotal] = useState(0);
  const [loaded, setLoaded] = useState(false);
  const [search, setSearch] = useState("");
  const [view, setView] = useState(savedView);
  const [grain, setGrain] = useState<Grain>(savedGrain);
  const [removing, setRemoving] = useState<Source | null>(null);
  const [viewingId, setViewingId] = useState<string | null>(null);
  const viewIndex = viewingId === null ? -1 : assets.findIndex(a => a.id === viewingId);
  const viewing = viewIndex >= 0 ? assets[viewIndex] : null;
  const searchInput = useRef<HTMLInputElement>(null);
  const sentinel = useRef<HTMLDivElement>(null);
  // Bumped on every reset, so responses for an older search or catalogue are dropped.
  const generation = useRef(0);
  const loadingMore = useRef(false);
  const searchRef = useRef("");

  const reload = useCallback(async () => {
    if (!native) return;
    const gen = ++generation.current;
    loadingMore.current = false;
    try {
      const [s, st, page] = await Promise.all([
        invoke<Source[]>("list_sources"), invoke<Stats>("get_library_stats"),
        invoke<AssetPage>("list_assets", { query: searchRef.current, offset: 0, limit: PAGE_SIZE })
      ]);
      if (gen !== generation.current) return;
      setSources(s); setStats(st); setAssets(page.items); setTotal(page.total); setLoaded(true);
    } catch (e) { if (gen === generation.current) setError(String(e)); }
  }, [native]);

  const loadMore = useCallback(async () => {
    if (loadingMore.current || assets.length >= total) return;
    loadingMore.current = true;
    const gen = generation.current;
    try {
      const page = await invoke<AssetPage>("list_assets", { query: searchRef.current, offset: assets.length, limit: PAGE_SIZE });
      if (gen !== generation.current) return;
      setAssets(current => [...current, ...page.items]); setTotal(page.total);
    } catch (e) { if (gen === generation.current) setError(String(e)); }
    finally { if (gen === generation.current) loadingMore.current = false; }
  }, [assets.length, total]);

  useEffect(() => { if (viewIndex >= 0 && viewIndex >= assets.length - 5) void loadMore(); }, [viewIndex, assets.length, loadMore]);
  useEffect(() => {
    const timer = setTimeout(() => setSearch(query.trim()), 250);
    return () => clearTimeout(timer);
  }, [query]);
  useEffect(() => { searchRef.current = search; void reload(); }, [search, reload]);

  useEffect(() => {
    const node = sentinel.current;
    if (!node) return;
    const observer = new IntersectionObserver(entries => { if (entries[0].isIntersecting) void loadMore(); }, { rootMargin: "800px" });
    observer.observe(node);
    return () => observer.disconnect();
  }, [loadMore, active]);

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault(); searchInput.current?.focus(); searchInput.current?.select();
      }
      if (e.key === "Escape") { setRemoving(null); setViewingId(null); }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  function changeGrain(next: Grain) {
    setGrain(next);
    try { localStorage.setItem("lumen.grain", next); } catch { /* preference only */ }
  }
  function changeView(next: "grid" | "list") {
    setView(next);
    try { localStorage.setItem("lumen.view", next); } catch { /* preference only */ }
  }

  async function removeSource(source: Source) {
    setRemoving(null); setError(""); setScanMessage("");
    try {
      await invoke("remove_source", { sourceId: source.id });
      await reload();
      setScanMessage(`Removed ${source.name}. Its files were not touched.`);
    } catch (e) { setError(String(e)); }
  }

  async function addFolder() {
    if (scanning) return;
    if (!native) { setError("Run Lumen as a macOS desktop app to select a folder."); return; }
    try {
      const path = await invoke<string | null>("choose_folder");
      if (!path) return;
      const id = await invoke<string>("add_folder_source", { path });
      setScanning(true); setScanMessage("Scanning folder and preparing previews…"); setError("");
      const result = await invoke<ScanResult>("scan_source", { sourceId: id });
      setScanMessage(`Scan complete: ${result.indexed} indexed, ${result.skipped} unchanged, ${result.errors} errors.`);
      await reload();
    } catch (e) { setError(String(e)); }
    finally { setScanning(false); }
  }
  async function rescan(targets: Source[]) {
    if (scanning || !targets.length) return;
    setScanning(true); setError("");
    const done: string[] = [], failed: string[] = [];
    for (const source of targets) {
      setScanMessage(`Scanning ${source.name}…`);
      try {
        const result = await invoke<ScanResult>("scan_source", { sourceId: source.id });
        done.push(`${source.name}: ${result.indexed} indexed, ${result.skipped} unchanged, ${result.errors} errors.`);
      } catch (e) { failed.push(`${source.name}: ${String(e)}`); }
    }
    await reload();
    setScanMessage(done.join(" "));
    if (failed.length) setError(failed.join(" "));
    setScanning(false);
  }
  const filteredSources = useMemo(() => sources.filter(s => s.name.toLowerCase().includes(query.toLowerCase())), [sources, query]);

  return <div className="app-shell">
    <aside className="sidebar">
      <div className="brand"><img className="brand-mark" src="/logo.svg" alt="" width="32" height="32"/><span>LUMEN</span></div>
      <div className="sidebar-label">LIBRARY</div>
      <nav>{nav.map(item => <button key={item.label} className={`nav-item ${active === item.label ? "selected" : ""}`} onClick={() => setActive(item.label)}><item.icon size={17}/><span>{item.label}</span>{item.label === "Library" && <span className="nav-count">{stats.assets.toLocaleString()}</span>}</button>)}</nav>
      <div className="sidebar-label source-heading">SOURCES <button title="Add folder" onClick={addFolder}><Plus size={15}/></button></div>
      <div className="source-list">{sources.map(s => <button className="source-item" key={s.id} onClick={() => { setActive("Sources"); setQuery(""); }}><HardDrive size={15}/><span title={s.root_path}>{s.name}</span><i className={s.status === "online" ? "online" : ""}/></button>)}
      {!sources.length && <p className="muted small">No sources connected yet.</p>}</div>
      <div className="sidebar-bottom"><div className="privacy"><ShieldCheck size={15}/><span>Your originals stay where they are.</span></div><button className={`nav-item ${active === "Settings" ? "selected" : ""}`} onClick={() => setActive("Settings")}><Settings size={17}/>Settings</button></div>
    </aside>
    <main className="main">
      <header className="topbar"><div className="breadcrumb">{active}<ChevronDown size={14}/></div><div className="top-actions"><div className="search"><Search size={16}/><input ref={searchInput} value={query} onChange={e=>setQuery(e.target.value)} placeholder="Search your library"/><kbd>⌘ K</kbd></div><button className="icon-button" title="Rescan sources" disabled={scanning} onClick={() => void rescan(sources)}><RefreshCw size={16}/></button><button className="avatar">L</button></div></header>
      <section className="content">
        <div className="page-heading"><div><div className="eyebrow">YOUR PHOTOGRAPHIC WORLD</div><h1>{active}</h1><p className="subtitle">{stats.assets.toLocaleString()} photos and videos · {stats.sources} connected sources</p></div><div className="heading-actions"><div className="segmented" role="group" aria-label="Group photos by">{GRAINS.map(g => <button key={g.id} className={grain === g.id ? "selected" : ""} aria-pressed={grain === g.id} onClick={() => changeGrain(g.id)}>{g.label}</button>)}</div><button className={`secondary-button ${view === "grid" ? "selected" : ""}`} title="Grid view" aria-pressed={view === "grid"} onClick={() => changeView("grid")}><LayoutGrid size={16}/></button><button className={`secondary-button ${view === "list" ? "selected" : ""}`} title="List view" aria-pressed={view === "list"} onClick={() => changeView("list")}><List size={16}/></button><button className="primary-button" onClick={addFolder}><Plus size={16}/> Add source</button></div></div>
        {error && <div className="notice error">{error}</div>}
        {scanMessage && <div className="notice">{scanning ? "⏳ " : "✓ "}{scanMessage}</div>}
        {active === "Sources" ? <div className="source-management"><h2>Connected sources</h2>{filteredSources.map(s=><div className="source-row" key={s.id}><HardDrive/><div><b>{s.name}</b><small>{s.root_path}</small></div><span>{s.status}</span><button className="secondary-button" disabled={scanning} onClick={() => void rescan([s])} title="Scan source"><RefreshCw size={15}/></button><button className="secondary-button" disabled={scanning} onClick={() => setRemoving(s)} title="Remove source"><Trash2 size={15}/></button></div>)}</div> : active === "Library" || active === "Timeline" ? (native && !loaded ? null : assets.length ? <>{groupAssets(assets, grain).map(group => <section className="date-group" key={group.key}><h3 className="date-header">{group.label}</h3><div className={view === "grid" ? "photo-grid" : "photo-list"}>{group.items.map(a => <button className="photo-tile" key={a.id} onClick={() => setViewingId(a.id)} title={`${a.filename}${a.sort_date ? ` · ${a.sort_date.slice(0, 16)}${a.date_source === "filename" ? " (from filename)" : a.date_source === "modified" ? " (file date)" : ""}` : ""}`}><Thumb asset={a}/>{a.media_type === "video" && <em className="video-badge"><Play size={10} fill="currentColor"/>{formatDuration(a.duration_seconds)}</em>}<span>{a.filename}</span>{view === "list" && <time>{a.sort_date ?? ""}</time>}</button>)}</div></section>)}{assets.length < total && <div ref={sentinel} className="load-more"><button onClick={() => void loadMore()}>Load more ({assets.length.toLocaleString()} of {total.toLocaleString()})</button></div>}</> : stats.assets ? <div className="library-empty"><Search size={30}/><h2>No matches for “{search}”</h2><p>Try a different filename.</p></div> : <div className="welcome"><div className="welcome-art"><div className="art-orb orb-one"/><div className="art-orb orb-two"/><div className="art-photo"><ImagePlus size={35}/><span>YOUR PHOTOS</span></div></div><h2>{scanning ? "Building your photo catalogue…" : "Your photos, finally together."}</h2><p>Connect your photo folders. Lumen scans nested folders, reads available metadata and generates previews while leaving original files where they are.</p><button className="primary-button large" onClick={addFolder} disabled={scanning}><Plus size={17}/> {scanning ? "Scanning…" : "Connect a photo folder"}</button><div className="welcome-foot"><ShieldCheck size={15}/> Read-only catalogue · Originals are never moved</div><div className="source-options"><div><HardDrive size={18}/><b>Mac folders</b><span>Recursive indexing available</span></div><div><Images size={18}/><b>Apple Photos</b><span>Native connector not yet implemented</span><em>Next milestone</em></div><div><FolderHeart size={18}/><b>External drives</b><span>Folder scanning when mounted</span><em>Next milestone</em></div></div></div>) : <div className="library-empty"><Sparkles size={30}/><h2>{active} is coming next</h2><p>The catalogue and indexing foundation is being built first.</p></div>}
      </section>
    </main>
    {viewing && <Viewer asset={viewing} position={viewIndex} total={total} onClose={() => setViewingId(null)}
      onPrev={viewIndex > 0 ? () => setViewingId(assets[viewIndex - 1].id) : null}
      onNext={viewIndex < assets.length - 1 ? () => setViewingId(assets[viewIndex + 1].id) : null}/>}
    {removing && <div className="modal-backdrop" onClick={() => setRemoving(null)}><div className="modal" role="dialog" aria-modal="true" onClick={e => e.stopPropagation()}><h2>Remove “{removing.name}” from Lumen?</h2><p>Its photos will disappear from your library unless another source also contains them. No files in <code>{removing.root_path}</code> will be deleted or changed.</p><div className="modal-actions"><button className="secondary-text" autoFocus onClick={() => setRemoving(null)}>Cancel</button><button className="danger-button" onClick={() => void removeSource(removing)}>Remove source</button></div></div></div>}
  </div>;
}