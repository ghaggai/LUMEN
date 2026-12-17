import { useEffect, useMemo, useState } from "react";
import { invoke, isTauri, convertFileSrc } from "@tauri-apps/api/core";
import { Images, Clock3, Users, MapPin, Sparkles, Heart, FolderHeart, Copy, HardDrive, Settings, Search, Plus, LayoutGrid, List, ChevronDown, ImagePlus, ShieldCheck, RefreshCw, Film, ImageOff } from "lucide-react";

type Source = { id: string; name: string; source_type: string; root_path: string; status: string };
type Stats = { assets: number; sources: number };
type Asset = { id: string; filename: string; captured_at: string | null; width: number | null; height: number | null; thumbnail_path: string | null; media_type: string };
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

  async function refresh() {
    if (!native) return;
    try {
      const [s, st, a] = await Promise.all([
        invoke<Source[]>("list_sources"), invoke<Stats>("get_library_stats"), invoke<Asset[]>("list_assets", { limit: 1000 })
      ]);
      setSources(s); setStats(st); setAssets(a); setError("");
    } catch (e) { setError(String(e)); }
  }
  useEffect(() => { void refresh(); }, []);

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
      await refresh();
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
    await refresh();
    setScanMessage(done.join(" "));
    if (failed.length) setError(failed.join(" "));
    setScanning(false);
  }
  const filteredSources = useMemo(() => sources.filter(s => s.name.toLowerCase().includes(query.toLowerCase())), [sources, query]);
  const filteredAssets = useMemo(() => assets.filter(a => a.filename.toLowerCase().includes(query.toLowerCase())), [assets, query]);

  return <div className="app-shell">
    <aside className="sidebar">
      <div className="brand"><div className="brand-mark">L</div><span>LUMEN</span></div>
      <div className="sidebar-label">LIBRARY</div>
      <nav>{nav.map(item => <button key={item.label} className={`nav-item ${active === item.label ? "selected" : ""}`} onClick={() => setActive(item.label)}><item.icon size={17}/><span>{item.label}</span>{item.label === "Library" && <span className="nav-count">{stats.assets.toLocaleString()}</span>}</button>)}</nav>
      <div className="sidebar-label source-heading">SOURCES <button title="Add folder" onClick={addFolder}><Plus size={15}/></button></div>
      <div className="source-list">{sources.map(s => <button className="source-item" key={s.id} onClick={() => { setActive("Sources"); setQuery(""); }}><HardDrive size={15}/><span title={s.root_path}>{s.name}</span><i className={s.status === "online" ? "online" : ""}/></button>)}
      {!sources.length && <p className="muted small">No sources connected yet.</p>}</div>
      <div className="sidebar-bottom"><div className="privacy"><ShieldCheck size={15}/><span>Your originals stay where they are.</span></div><button className={`nav-item ${active === "Settings" ? "selected" : ""}`} onClick={() => setActive("Settings")}><Settings size={17}/>Settings</button></div>
    </aside>
    <main className="main">
      <header className="topbar"><div className="breadcrumb">{active}<ChevronDown size={14}/></div><div className="top-actions"><div className="search"><Search size={16}/><input value={query} onChange={e=>setQuery(e.target.value)} placeholder="Search your library"/><kbd>⌘ K</kbd></div><button className="icon-button" title="Rescan sources" disabled={scanning} onClick={() => void rescan(sources)}><RefreshCw size={16}/></button><button className="avatar">L</button></div></header>
      <section className="content">
        <div className="page-heading"><div><div className="eyebrow">YOUR PHOTOGRAPHIC WORLD</div><h1>{active}</h1><p className="subtitle">{stats.assets.toLocaleString()} photos and videos · {stats.sources} connected sources</p></div><div className="heading-actions"><button className="secondary-button" title="Grid view"><LayoutGrid size={16}/></button><button className="secondary-button" title="List view"><List size={16}/></button><button className="primary-button" onClick={addFolder}><Plus size={16}/> Add source</button></div></div>
        {error && <div className="notice error">{error}</div>}
        {scanMessage && <div className="notice">{scanning ? "⏳ " : "✓ "}{scanMessage}</div>}
        {active === "Sources" ? <div className="source-management"><h2>Connected sources</h2>{filteredSources.map(s=><div className="source-row" key={s.id}><HardDrive/><div><b>{s.name}</b><small>{s.root_path}</small></div><span>{s.status}</span><button className="secondary-button" disabled={scanning} onClick={() => void rescan([s])} title="Scan source"><RefreshCw size={15}/></button></div>)}</div> : active === "Library" || active === "Timeline" ? (filteredAssets.length ? <div className="photo-grid">{filteredAssets.map(a => <button className="photo-tile" key={a.id} title={`${a.filename}${a.captured_at ? ` · ${a.captured_at}` : ""}`}><Thumb asset={a}/><span>{a.filename}</span></button>)}</div> : assets.length ? <div className="library-empty"><Search size={30}/><h2>No matches for “{query}”</h2><p>Try a different filename.</p></div> : <div className="welcome"><div className="welcome-art"><div className="art-orb orb-one"/><div className="art-orb orb-two"/><div className="art-photo"><ImagePlus size={35}/><span>YOUR PHOTOS</span></div></div><h2>{scanning ? "Building your photo catalogue…" : "Your photos, finally together."}</h2><p>Connect your photo folders. Lumen scans nested folders, reads available metadata and generates previews while leaving original files where they are.</p><button className="primary-button large" onClick={addFolder} disabled={scanning}><Plus size={17}/> {scanning ? "Scanning…" : "Connect a photo folder"}</button><div className="welcome-foot"><ShieldCheck size={15}/> Read-only catalogue · Originals are never moved</div><div className="source-options"><div><HardDrive size={18}/><b>Mac folders</b><span>Recursive indexing available</span></div><div><Images size={18}/><b>Apple Photos</b><span>Native connector not yet implemented</span><em>Next milestone</em></div><div><FolderHeart size={18}/><b>External drives</b><span>Folder scanning when mounted</span><em>Next milestone</em></div></div></div>) : <div className="library-empty"><Sparkles size={30}/><h2>{active} is coming next</h2><p>The catalogue and indexing foundation is being built first.</p></div>}
      </section>
    </main>
  </div>;
}