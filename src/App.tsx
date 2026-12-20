import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke, isTauri, convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { WORLD_PATH, WORLD_VIEWBOX } from "./worldMap";
import { Images, Clock3, Users, MapPin, Sparkles, Heart, FolderHeart, Copy, HardDrive, Settings, Search, Plus, LayoutGrid, List, ChevronDown, ImagePlus, ShieldCheck, RefreshCw, Film, ImageOff, Trash2, Play, X, ExternalLink, ChevronLeft, ChevronRight, Info, Check, FolderPlus, FolderOpen, CheckSquare, Pencil, ArrowLeft, Wand2, EyeOff, Merge, Pause, Play as PlayIcon, Download, SlidersHorizontal, RotateCcw, RotateCw } from "lucide-react";

type Source = { id: string; name: string; source_type: string; root_path: string; status: string };
type Stats = { assets: number; sources: number };
type Asset = { id: string; filename: string; captured_at: string | null; width: number | null; height: number | null; thumbnail_path: string | null; duration_seconds: number | null; sort_date: string | null; date_source: string | null; media_type: string; favorite: boolean };
type AssetFile = { url: string; media_type: string; mime_type: string };
type Album = { id: string; name: string; count: number; cover: string | null };
type Details = { id: string; filename: string; folder: string; source: string; path: string; media_type: string; file_size: number | null; width: number | null; height: number | null; duration_seconds: number | null; date: string | null; date_source: string | null; favorite: boolean; albums: string[]; camera: string | null; lens: string | null; exposure: string | null; latitude: number | null; longitude: number | null; labels: string[]; place: string | null; people: { id: string; name: string | null }[] };
type Person = { id: string; name: string | null; count: number; cover: string | null; hidden: boolean };
type Place = { city: string; country: string; count: number; lat: number; lng: number; cover: string | null };
type PlacesOverview = { places: Place[]; countries: { country: string; count: number }[]; unplaced: number };
type AppInfo = { version: string; data_dir: string; preview_dir: string; preview_bytes: number; preview_count: number; face_model_ready: boolean; face_model_dir: string; analysis_available: boolean };
type SmartAlbum = { key: string; title: string; subtitle: string; kind: string; count: number; cover: string | null };
type AnalysisStatus = { available: boolean; paused: boolean; done: number; total: number };
type Bucket = { month: string; count: number };
type MemoryGroup = { year: number; total: number; items: Asset[] };
type DupGroup = { sha256: string; items: Asset[] };
type Edit = { rotation: number; brightness: number; contrast: number; saturation: number };
const NO_EDIT: Edit = { rotation: 0, brightness: 1, contrast: 1, saturation: 1 };
type AlbumDialog = { kind: "trash"; ids: string[] } | { kind: "create" } | { kind: "rename" | "delete"; album: Album } | { kind: "save-smart"; title: string; scope: string } | { kind: "rename-person"; person: Person } | { kind: "merge-person"; person: Person };
const formatBytes = (n: number | null) => n === null ? "—" : n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(0)} KB` : n < 1073741824 ? `${(n / 1048576).toFixed(1)} MB` : `${(n / 1073741824).toFixed(2)} GB`;
type AssetPage = { items: Asset[]; total: number };
const PAGE_SIZE = 200;
type ScanResult = { discovered: number; indexed: number; skipped: number; errors: number };
const nav = [
  { label: "Library", icon: Images }, { label: "Timeline", icon: Clock3 },
  { label: "People", icon: Users }, { label: "Places", icon: MapPin },
  { label: "Memories", icon: Sparkles }, { label: "Favorites", icon: Heart },
  { label: "Albums", icon: FolderHeart }, { label: "Duplicates", icon: Copy },
];
function WorldMap({ places, onPick }: { places: Place[]; onPick: (p: Place) => void }) {
  const [zoom, setZoom] = useState({ x: 0, y: 0, w: 3600 });
  const drag = useRef<{ x: number; y: number } | null>(null);
  const h = zoom.w * 1420 / 3600;
  const max = Math.max(1, ...places.map(p => p.count));
  const scale = zoom.w / 3600;
  const zoomBy = (f: number, cx = zoom.x + zoom.w / 2, cy = zoom.y + h / 2) => setZoom(z => {
    const w = Math.min(3600, Math.max(120, z.w * f)); const hh = w * 1420 / 3600;
    const x = Math.min(3600 - w, Math.max(0, cx - (cx - z.x) * w / z.w)); const y = Math.min(1420 - hh, Math.max(0, cy - (cy - z.y) * hh / (z.w * 1420 / 3600)));
    return { x, y, w };
  });
  const focus = places.length ? (() => { const xs = places.map(p => (p.lng + 180) * 10), ys = places.map(p => (84 - p.lat) * 10); return { x: Math.min(...xs), y: Math.min(...ys), x2: Math.max(...xs), y2: Math.max(...ys) }; })() : null;
  const fit = () => { if (!focus) return; const w = Math.min(3600, Math.max(400, (focus.x2 - focus.x) * 1.4, (focus.y2 - focus.y) * 1.4 * 3600 / 1420)); const hh = w * 1420 / 3600;
    setZoom({ x: Math.min(3600 - w, Math.max(0, (focus.x + focus.x2) / 2 - w / 2)), y: Math.min(1420 - hh, Math.max(0, (focus.y + focus.y2) / 2 - hh / 2)), w }); };
  useEffect(fit, [places.length]); // eslint-disable-line react-hooks/exhaustive-deps
  return <div className="world-map">
    <svg viewBox={`${zoom.x} ${zoom.y} ${zoom.w} ${h}`} role="img" aria-label="Map of where your photos were taken"
      onWheel={e => { e.preventDefault(); const r = e.currentTarget.getBoundingClientRect(); zoomBy(e.deltaY < 0 ? 0.8 : 1.25, zoom.x + (e.clientX - r.left) / r.width * zoom.w, zoom.y + (e.clientY - r.top) / r.height * h); }}
      onPointerDown={e => { drag.current = { x: e.clientX, y: e.clientY }; }}
      onPointerMove={e => { if (!drag.current) return; const r = e.currentTarget.getBoundingClientRect(); const dx = (e.clientX - drag.current.x) / r.width * zoom.w, dy = (e.clientY - drag.current.y) / r.height * h; drag.current = { x: e.clientX, y: e.clientY };
        setZoom(z => ({ ...z, x: Math.min(3600 - z.w, Math.max(0, z.x - dx)), y: Math.min(1420 - h, Math.max(0, z.y - dy)) })); }}
      onPointerUp={() => { drag.current = null; }} onPointerLeave={() => { drag.current = null; }}>
      <path d={WORLD_PATH} className="land"/>
      {places.map(p => <circle key={`${p.city}|${p.country}`} className="map-dot" cx={(p.lng + 180) * 10} cy={(84 - p.lat) * 10} r={(10 + 26 * Math.sqrt(p.count / max)) * Math.max(0.25, scale)} onClick={() => onPick(p)}><title>{p.city}, {p.country} · {p.count} {p.count === 1 ? "photo" : "photos"}</title></circle>)}
    </svg>
    <div className="map-controls"><button onClick={() => zoomBy(0.6)} aria-label="Zoom in">+</button><button onClick={() => zoomBy(1.6)} aria-label="Zoom out">−</button><button onClick={fit} aria-label="Fit all places">⤢</button></div>
  </div>;
}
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
function Viewer({ asset, position, total, onClose, onPrev, onNext, onFavorite, onAddToAlbum, onOpenPerson, onExport, onTrash, onSaveCopy, refreshKey }: {
  asset: Asset; position: number; total: number; onClose: () => void; onPrev: (() => void) | null; onNext: (() => void) | null;
  onFavorite: () => void; onAddToAlbum: () => void; onOpenPerson: (id: string) => void; onExport: () => void; onTrash: () => void; onSaveCopy: () => Promise<void>; refreshKey: number }) {
  const [playing, setPlaying] = useState(false);
  const [editing, setEditing] = useState(false);
  const [edit, setEdit] = useState<Edit>(NO_EDIT);
  const [file, setFile] = useState<AssetFile | null>(null);
  const [problem, setProblem] = useState("");
  const [showInfo, setShowInfo] = useState(false);
  const [details, setDetails] = useState<Details | null>(null);
  const [zoom, setZoom] = useState({ s: 1, x: 0, y: 0 });
  const drag = useRef<{ px: number; py: number; x: number; y: number; moved: boolean } | null>(null);
  const stage = useRef<HTMLDivElement>(null);
  const isVideo = asset.media_type === "video";
  useEffect(() => {
    let live = true;
    setFile(null); setProblem(""); setZoom({ s: 1, x: 0, y: 0 });
    invoke<AssetFile>("asset_file", { assetId: asset.id }).then(f => { if (live) setFile(f); }, e => { if (live) setProblem(String(e)); });
    return () => { live = false; };
  }, [asset.id]);
  useEffect(() => {
    let live = true; setEdit(NO_EDIT);
    if (asset.media_type !== "video") invoke<Edit>("get_edit", { assetId: asset.id }).then(e => { if (live) setEdit(e); }, () => {});
    return () => { live = false; };
  }, [asset.id, asset.media_type]);
  function changeEdit(next: Edit) { setEdit(next); void invoke("set_edit", { assetId: asset.id, edit: next }).catch(e => setProblem(String(e))); }
  // Slideshow: photos stay four seconds, videos play out their length first.
  useEffect(() => {
    if (!playing) return;
    if (isVideo) return;
    if (!onNext) { setPlaying(false); return; }
    const t = window.setTimeout(onNext, 4000);
    return () => window.clearTimeout(t);
  }, [playing, asset.id, isVideo, onNext]);
  useEffect(() => {
    if (!playing || !isVideo) return;
    const v = stage.current?.querySelector("video");
    if (!v) return;
    const done = () => { if (onNext) onNext(); else setPlaying(false); };
    v.addEventListener("ended", done);
    return () => v.removeEventListener("ended", done);
  }, [playing, isVideo, onNext, file]);
  useEffect(() => {
    if (!showInfo) return;
    let live = true;
    invoke<Details>("asset_details", { assetId: asset.id }).then(d => { if (live) setDetails(d); }, () => { if (live) setDetails(null); });
    return () => { live = false; };
  }, [showInfo, asset.id, refreshKey]);

  const zoomAt = useCallback((factor: number, cx?: number, cy?: number) => setZoom(z => {
    const s = Math.min(12, Math.max(1, z.s * factor));
    if (s === 1) return { s: 1, x: 0, y: 0 };
    const box = stage.current?.getBoundingClientRect();
    // keep the point under the cursor fixed while scaling
    const ox = box && cx !== undefined ? cx - (box.left + box.width / 2) : 0, oy = box && cy !== undefined ? cy - (box.top + box.height / 2) : 0;
    return { s, x: ox - (ox - z.x) * (s / z.s), y: oy - (oy - z.y) * (s / z.s) };
  }), []);

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if ((e.target as HTMLElement | null)?.tagName === "VIDEO") return; // let the player keep its own arrow keys
      const k = e.key.toLowerCase();
      if (e.key === "ArrowLeft" && onPrev) { e.preventDefault(); onPrev(); }
      else if (e.key === "ArrowRight" && onNext) { e.preventDefault(); onNext(); }
      else if (k === "f") {
        try { if (document.fullscreenElement) void document.exitFullscreen(); else void document.documentElement.requestFullscreen(); } catch { /* not supported here */ }
      }
      else if (e.key === " ") { e.preventDefault(); setPlaying(v => !v); }
      else if (k === "e" && !isVideo) setEditing(v => !v);
      else if (k === "i") setShowInfo(v => !v);
      else if (k === "l" || k === "h") onFavorite();
      else if (!isVideo && (k === "+" || k === "=")) zoomAt(1.5);
      else if (!isVideo && (k === "-" || k === "_")) zoomAt(1 / 1.5);
      else if (!isVideo && k === "0") setZoom({ s: 1, x: 0, y: 0 });
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onPrev, onNext, onFavorite, isVideo, zoomAt]);

  useEffect(() => {
    const node = stage.current;
    if (!node || isVideo) return;
    const onWheel = (e: WheelEvent) => { e.preventDefault(); zoomAt(e.deltaY < 0 ? 1.15 : 1 / 1.15, e.clientX, e.clientY); };
    node.addEventListener("wheel", onWheel, { passive: false });
    return () => node.removeEventListener("wheel", onWheel);
  }, [isVideo, zoomAt]);
  const openExternally = () => invoke("open_asset_externally", { assetId: asset.id }).catch(e => setProblem(String(e)));
  const reveal = () => invoke("reveal_asset", { assetId: asset.id }).catch(e => setProblem(String(e)));
  const zoomed = zoom.s > 1;
  const edited = edit.rotation !== 0 || edit.brightness !== 1 || edit.contrast !== 1 || edit.saturation !== 1;
  const sideways = edit.rotation === 90 || edit.rotation === 270;
  const box = stage.current;
  const room = box ? (() => { const c = getComputedStyle(box); return { w: box.clientWidth - parseFloat(c.paddingLeft) - parseFloat(c.paddingRight), h: box.clientHeight - parseFloat(c.paddingTop) - parseFloat(c.paddingBottom) }; })() : null;
  // A picture turned on its side must fit the stage the other way round.
  const fit: React.CSSProperties = sideways && room ? { maxWidth: room.h, maxHeight: room.w } : {};
  const picture: React.CSSProperties = { ...fit, filter: edited ? `brightness(${edit.brightness}) contrast(${edit.contrast}) saturate(${edit.saturation})` : undefined,
    transform: `translate(${zoom.x}px, ${zoom.y}px) scale(${zoom.s}) rotate(${edit.rotation}deg)` };
  return <div className="viewer" role="dialog" aria-modal="true" aria-label={asset.filename} onClick={onClose}>
    <div className="viewer-bar" onClick={e => e.stopPropagation()}>
      <div className="viewer-title"><b>{asset.filename}</b><small>{asset.sort_date ? asset.sort_date.slice(0, 16).replace("T", " ") : ""} · {position + 1} of {total.toLocaleString()}{zoomed ? ` · ${Math.round(zoom.s * 100)}%` : ""}{edited ? " · edited" : ""}</small></div>
      <button className={`secondary-button ${asset.favorite ? "fav-on" : ""}`} onClick={onFavorite} title={asset.favorite ? "Remove from favorites (L)" : "Add to favorites (L)"} aria-pressed={asset.favorite}><Heart size={15} fill={asset.favorite ? "currentColor" : "none"}/></button>
      <button className="secondary-button" onClick={onAddToAlbum} title="Add to album"><FolderPlus size={15}/></button>
      <button className={`secondary-button ${playing ? "selected" : ""}`} onClick={() => setPlaying(v => !v)} title={playing ? "Pause slideshow (Space)" : "Play slideshow (Space)"} aria-pressed={playing}>{playing ? <Pause size={15}/> : <PlayIcon size={15}/>}</button>
      {!isVideo && <button className={`secondary-button ${editing ? "selected" : ""}`} onClick={() => setEditing(v => !v)} title="Edit (E)" aria-pressed={editing}><SlidersHorizontal size={15}/></button>}
      <button className={`secondary-button ${showInfo ? "selected" : ""}`} onClick={() => setShowInfo(v => !v)} title="Details (I)" aria-pressed={showInfo}><Info size={15}/></button>
      <button className="secondary-button" onClick={onExport} title="Export a copy"><Download size={15}/></button>
      <button className="secondary-button" onClick={onTrash} title="Move to Trash"><Trash2 size={15}/></button>
      <button className="secondary-button" onClick={reveal} title="Show in Finder"><FolderOpen size={15}/></button>
      <button className="secondary-button" onClick={openExternally} title="Open in default app"><ExternalLink size={15}/></button>
      <button className="secondary-button" onClick={onClose} title="Close (Esc)"><X size={15}/></button></div>
    <div className={`viewer-stage ${zoomed ? "zoomed" : ""} ${showInfo || editing ? "info-open" : ""}`} ref={stage}
      onPointerDown={e => { if (zoomed) { drag.current = { px: e.clientX, py: e.clientY, x: zoom.x, y: zoom.y, moved: false }; (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId); } }}
      onPointerMove={e => { const d = drag.current; if (d) { const dx = e.clientX - d.px, dy = e.clientY - d.py; if (Math.abs(dx) + Math.abs(dy) > 3) d.moved = true; setZoom(z => ({ ...z, x: d.x + dx, y: d.y + dy })); } }}
      onPointerUp={() => { setTimeout(() => { drag.current = null; }, 0); }}>
      {problem ? <div className="viewer-problem" onClick={e => e.stopPropagation()}><p>{problem}</p>{file && <button className="primary-button" onClick={openExternally}>Open in default app</button>}</div>
        : !file ? <div className="viewer-problem"><p>Opening…</p></div>
        : isVideo ? <video key={file.url} src={file.url} controls autoPlay playsInline onClick={e => e.stopPropagation()}
            onError={() => setProblem("This video's format can't be played inside Lumen.")}/>
        : <img key={file.url} src={file.url} alt={asset.filename} draggable={false}
            style={picture}
            onClick={e => { e.stopPropagation(); if (drag.current?.moved) return; }}
            onDoubleClick={e => { e.stopPropagation(); if (zoomed) setZoom({ s: 1, x: 0, y: 0 }); else zoomAt(2.5, e.clientX, e.clientY); }}
            onError={e => { if (asset.thumbnail_path) e.currentTarget.src = convertFileSrc(asset.thumbnail_path); else setProblem("This image can't be displayed."); }}/>}
    </div>
    {editing && !isVideo && <aside className="viewer-info edit-panel" onClick={e => e.stopPropagation()}>
      <h3>Edit</h3>
      <p className="muted small">Edits are saved with Lumen and never change your original. Use “Save a copy” to get an edited file.</p>
      <div className="edit-rotate"><button className="secondary-button has-label" onClick={() => changeEdit({ ...edit, rotation: (edit.rotation + 270) % 360 })}><RotateCcw size={15}/> Left</button><button className="secondary-button has-label" onClick={() => changeEdit({ ...edit, rotation: (edit.rotation + 90) % 360 })}><RotateCw size={15}/> Right</button></div>
      {([["brightness", "Brightness", 0.5, 1.5], ["contrast", "Contrast", 0.5, 1.5], ["saturation", "Color", 0, 2]] as const).map(([key, label, min, max]) => <label key={key} className="edit-slider"><span>{label}<em>{Math.round(edit[key] * 100 - 100) > 0 ? "+" : ""}{Math.round(edit[key] * 100 - 100)}</em></span><input type="range" min={min} max={max} step={0.02} value={edit[key]} onChange={e => changeEdit({ ...edit, [key]: Number(e.target.value) })}/></label>)}
      <div className="settings-actions"><button className="secondary-button has-label" disabled={!edited} onClick={() => changeEdit(NO_EDIT)}>Reset</button><button className="primary-button" onClick={() => void onSaveCopy()}>Save a copy…</button></div>
    </aside>}
    {showInfo && !editing && <aside className="viewer-info" onClick={e => e.stopPropagation()}>
      <h3>Details</h3>
      {details ? <dl>
        <dt>File</dt><dd>{details.filename}</dd>
        <dt>Taken</dt><dd>{details.date ? details.date.slice(0, 19).replace("T", " ") : "Unknown"}{details.date_source === "filename" ? " (from filename)" : details.date_source === "modified" ? " (file date)" : ""}</dd>
        {details.width && details.height ? <><dt>Size</dt><dd>{details.width} × {details.height} px ({((details.width * details.height) / 1e6).toFixed(1)} MP)</dd></> : null}
        {details.duration_seconds ? <><dt>Length</dt><dd>{formatDuration(details.duration_seconds)}</dd></> : null}
        {details.camera && <><dt>Camera</dt><dd>{details.camera}{details.lens ? <small className="sub">{details.lens}</small> : null}</dd></>}
        {details.exposure && <><dt>Exposure</dt><dd>{details.exposure}</dd></>}
        {details.place && <><dt>Place</dt><dd>{details.place}</dd></>}{details.latitude !== null && details.longitude !== null && <><dt>Location</dt><dd>{details.latitude.toFixed(5)}, {details.longitude.toFixed(5)}<button className="link-button" onClick={() => void invoke("open_location", { latitude: details.latitude, longitude: details.longitude })}>View on map</button></dd></>}
        <dt>File size</dt><dd>{formatBytes(details.file_size)}</dd>
        <dt>Source</dt><dd>{details.source}</dd>
        <dt>Folder</dt><dd>{details.folder || "(top level)"}</dd>
        <dt>Path</dt><dd className="path">{details.path}</dd>
        {details.people.length > 0 && <><dt>People</dt><dd className="chips">{details.people.map(p => <button key={p.id} className="chip" onClick={() => onOpenPerson(p.id)}>{p.name ?? "Unnamed"}</button>)}</dd></>}
        {details.labels.length > 0 && <><dt>Looks like</dt><dd className="chips">{details.labels.map(l => <span key={l} className="chip static">{l}</span>)}</dd></>}
        <dt>Albums</dt><dd>{details.albums.length ? details.albums.join(", ") : "None"}</dd>
      </dl> : <p className="muted small">Loading…</p>}
    </aside>}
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
  const scanningRef = useRef(false);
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
  const [albums, setAlbums] = useState<Album[]>([]);
  const [albumId, setAlbumId] = useState<string | null>(null);
  const [albumDialog, setAlbumDialog] = useState<AlbumDialog | null>(null);
  const [dialogName, setDialogName] = useState("");
  const [pickerIds, setPickerIds] = useState<string[] | null>(null);
  const [selecting, setSelecting] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [dups, setDups] = useState<DupGroup[]>([]);
  const [infoKey, setInfoKey] = useState(0);
  const [buckets, setBuckets] = useState<Bucket[]>([]);
  const [people, setPeople] = useState<Person[]>([]);
  const [placesData, setPlacesData] = useState<PlacesOverview | null>(null);
  const [placeScope, setPlaceScope] = useState<{ scope: string; title: string } | null>(null);
  const [personId, setPersonId] = useState<string | null>(null);
  const [showHiddenPeople, setShowHiddenPeople] = useState(false);
  const [suggested, setSuggested] = useState<SmartAlbum[]>([]);
  const [smart, setSmart] = useState<SmartAlbum | null>(null);
  const [analysis, setAnalysis] = useState<AnalysisStatus | null>(null);
  const [memories, setMemories] = useState<MemoryGroup[]>([]);
  const [viewOverride, setViewOverride] = useState<Asset[] | null>(null);
  const [jump, setJump] = useState<string | null>(null);
  const [currentMonth, setCurrentMonth] = useState("");
  const lastPicked = useRef<string | null>(null);
  const scope = active === "Favorites" ? "favorites" : active === "Albums" && albumId ? `album:${albumId}` : active === "Albums" && smart ? smart.key : active === "People" && personId ? `person:${personId}` : active === "Places" && placeScope ? placeScope.scope : "all";
  const scopeRef = useRef("all");
  const inDuplicates = active === "Duplicates";
  const viewList = useMemo(() => viewOverride ?? (inDuplicates ? dups.flatMap(g => g.items) : assets), [viewOverride, inDuplicates, dups, assets]);
  const viewTotal = viewOverride || inDuplicates ? viewList.length : total;
  const viewIndex = viewingId === null ? -1 : viewList.findIndex(a => a.id === viewingId);
  const viewing = viewIndex >= 0 ? viewList[viewIndex] : null;
  const currentAlbum = albums.find(a => a.id === albumId) ?? null;
  const currentPerson = people.find(p => p.id === personId) ?? null;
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
        invoke<AssetPage>("list_assets", { query: searchRef.current, scope: scopeRef.current, offset: 0, limit: PAGE_SIZE })
      ]);
      if (gen !== generation.current) return;
      setSources(s); setStats(st); setAssets(page.items); setTotal(page.total); setLoaded(true);
      invoke<Bucket[]>("timeline_buckets", { query: searchRef.current, scope: scopeRef.current }).then(b => { if (gen === generation.current) setBuckets(b); }, () => {});
      const now = new Date();
      invoke<MemoryGroup[]>("on_this_day", { monthDay: `${String(now.getMonth() + 1).padStart(2, "0")}-${String(now.getDate()).padStart(2, "0")}`, year: now.getFullYear() })
        .then(m => { if (gen === generation.current) setMemories(m); }, () => {});
    } catch (e) { if (gen === generation.current) setError(String(e)); }
  }, [native]);

  const loadMore = useCallback(async (batch = PAGE_SIZE) => {
    if (loadingMore.current || assets.length >= total) return;
    loadingMore.current = true;
    const gen = generation.current;
    try {
      const page = await invoke<AssetPage>("list_assets", { query: searchRef.current, scope: scopeRef.current, offset: assets.length, limit: batch });
      if (gen !== generation.current) return;
      setAssets(current => [...current, ...page.items]); setTotal(page.total);
    } catch (e) { if (gen === generation.current) setError(String(e)); }
    finally { if (gen === generation.current) loadingMore.current = false; }
  }, [assets.length, total]);

  useEffect(() => { if (viewingId === null) setViewOverride(null); }, [viewingId]);
  useEffect(() => { if (!viewOverride && !inDuplicates && viewIndex >= 0 && viewIndex >= assets.length - 5) void loadMore(); }, [viewOverride, inDuplicates, viewIndex, assets.length, loadMore]);
  useEffect(() => {
    const timer = setTimeout(() => setSearch(query.trim()), 250);
    return () => clearTimeout(timer);
  }, [query]);
  useEffect(() => { searchRef.current = search; scopeRef.current = scope; void reload(); }, [search, scope, reload]);
  useEffect(() => { setSelected(new Set()); setSelecting(false); lastPicked.current = null; }, [scope, active]);
  const refreshAlbums = useCallback(async () => { if (native) { try { setAlbums(await invoke<Album[]>("list_albums")); } catch (e) { setError(String(e)); } } }, [native]);
  const refreshDups = useCallback(async () => { if (native) { try { setDups(await invoke<DupGroup[]>("list_duplicates")); } catch (e) { setError(String(e)); } } }, [native]);
  useEffect(() => { if (active === "Albums" || pickerIds) void refreshAlbums(); }, [active, pickerIds, refreshAlbums]);
  const refreshPeople = useCallback(async () => { if (native) { try { setPeople(await invoke<Person[]>("list_people", { includeHidden: showHiddenPeople })); } catch (e) { setError(String(e)); } } }, [native, showHiddenPeople]);
  const refreshAnalysis = useCallback(async () => { if (native) { try { setAnalysis(await invoke<AnalysisStatus>("analysis_status")); } catch { /* older backend */ } } }, [native]);
  useEffect(() => { if (active === "People") void refreshPeople(); }, [active, refreshPeople, analysis?.done]);
  useEffect(() => { if (active === "Places") void invoke<PlacesOverview>("list_places").then(setPlacesData, () => {}); }, [active, stats.assets]);
  useEffect(() => { if (active === "Albums") void invoke<SmartAlbum[]>("suggested_albums").then(setSuggested, () => {}); }, [active, analysis?.done]);
  useEffect(() => {
    void refreshAnalysis();
    if (!native) return;
    let last = 0;
    const stop = listen("analysis-progress", () => { const now = Date.now(); if (now - last > 2000) { last = now; void refreshAnalysis(); } });
    const timer = setInterval(() => void refreshAnalysis(), 15000);
    return () => { void stop.then(off => off()); clearInterval(timer); };
  }, [native, refreshAnalysis]);
  useEffect(() => { if (active === "Duplicates") void refreshDups(); }, [active, refreshDups, stats.assets]);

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
      if (e.key === "Escape") { setRemoving(null); setAlbumDialog(null); setPickerIds(null); setViewingId(v => (v ? null : v)); setSelecting(false); setSelected(new Set()); }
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

  useEffect(() => {
    if (!jump) return;
    const idx = buckets.findIndex(b => b.month === jump);
    if (idx < 0) { setJump(null); return; }
    const need = buckets.slice(0, idx + 1).reduce((n, b) => n + b.count, 0);
    if (assets.length < need && assets.length < total) { void loadMore(1000); return; }
    const groups = Array.from(document.querySelectorAll<HTMLElement>(".date-group[data-oldest]"));
    const target = groups.find(g => g.dataset.oldest && g.dataset.oldest <= jump);
    target?.scrollIntoView({ block: "start" });
    setJump(null);
  }, [jump, buckets, assets.length, total, loadMore]);
  useEffect(() => {
    let raf = 0;
    const onScroll = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => {
        const groups = Array.from(document.querySelectorAll<HTMLElement>(".date-group[data-newest]"));
        const first = groups.find(g => g.getBoundingClientRect().bottom > 140);
        setCurrentMonth(first?.dataset.newest ?? "");
      });
    };
    window.addEventListener("scroll", onScroll, { passive: true });
    onScroll();
    return () => { window.removeEventListener("scroll", onScroll); cancelAnimationFrame(raf); };
  }, [assets.length, grain, active]);

  async function renamePerson(person: Person, name: string) {
    try { await invoke("rename_person", { personId: person.id, name }); setAlbumDialog(null); void refreshPeople(); setInfoKey(k => k + 1); } catch (e) { setError(String(e)); }
  }
  async function mergePerson(source: Person, target: Person) {
    try { await invoke("merge_people", { target: target.id, sources: [source.id] }); setAlbumDialog(null); setPersonId(target.id); void refreshPeople(); await reload(); } catch (e) { setError(String(e)); }
  }
  async function hidePerson(person: Person, hidden: boolean) {
    try { await invoke("set_person_hidden", { personId: person.id, hidden }); setPersonId(null); void refreshPeople(); } catch (e) { setError(String(e)); }
  }
  async function removeSelectionFromPerson() {
    if (!personId || !selected.size) return;
    try { await invoke("remove_from_person", { personId, ids: [...selected] }); setSelected(new Set()); setSelecting(false); await reload(); void refreshPeople(); } catch (e) { setError(String(e)); }
  }
  async function saveSmartAsAlbum(name: string, albumScope: string) {
    try { await invoke("create_album_from_scope", { name, query: "", scope: albumScope }); setAlbumDialog(null); setScanMessage(`Saved the album “${name}”. Find it under Your albums.`); void refreshAlbums(); } catch (e) { setError(String(e)); }
  }
  function openPersonFromViewer(id: string) { setViewingId(null); setActive("People"); setAlbumId(null); setSmart(null); setPersonId(id); }

  function go(label: string) { setActive(label); setAlbumId(null); setSmart(null); setPersonId(null); setPlaceScope(null); if (!scanning) setScanMessage(""); setError(""); }

  async function setFavorite(ids: string[], favorite: boolean) {
    try {
      await invoke("set_favorite", { ids, favorite });
      const hit = new Set(ids), apply = (a: Asset) => hit.has(a.id) ? { ...a, favorite } : a;
      setAssets(cur => cur.map(apply));
      setDups(cur => cur.map(g => ({ ...g, items: g.items.map(apply) })));
      setMemories(cur => cur.map(g => ({ ...g, items: g.items.map(apply) })));
      setViewOverride(cur => cur && cur.map(apply));
      setInfoKey(k => k + 1);
    } catch (e) { setError(String(e)); }
  }
  async function addToAlbum(album: Album, ids: string[]) {
    try {
      await invoke("add_to_album", { albumId: album.id, ids });
      setPickerIds(null); setSelected(new Set()); setSelecting(false); setInfoKey(k => k + 1);
      setScanMessage(`Added ${ids.length} ${ids.length === 1 ? "item" : "items"} to “${album.name}”.`);
      void refreshAlbums();
    } catch (e) { setError(String(e)); }
  }
  async function createAlbum(name: string, thenAdd?: string[]) {
    try {
      const album = await invoke<Album>("create_album", { name });
      setAlbumDialog(null); setDialogName("");
      if (thenAdd?.length) await addToAlbum(album, thenAdd); else void refreshAlbums();
    } catch (e) { setError(String(e)); }
  }
  async function renameAlbum(album: Album, name: string) {
    try { await invoke("rename_album", { albumId: album.id, name }); setAlbumDialog(null); void refreshAlbums(); } catch (e) { setError(String(e)); }
  }
  async function deleteAlbum(album: Album) {
    try { await invoke("delete_album", { albumId: album.id }); setAlbumDialog(null); setAlbumId(null); void refreshAlbums(); setScanMessage(`Deleted album “${album.name}”. Its photos are still in your library.`); } catch (e) { setError(String(e)); }
  }
  async function exportIds(ids: string[]) {
    if (!ids.length) return;
    try {
      const dest = await invoke<string | null>("choose_folder"); if (!dest) return;
      const r = await invoke<{ done: number; failed: string[] }>("export_assets", { ids, dest });
      setScanMessage(`Copied ${r.done.toLocaleString()} ${r.done === 1 ? "file" : "files"} to ${dest}.`);
      if (r.failed.length) setError(`${r.failed.length} could not be copied: ${r.failed[0]}`);
    } catch (e) { setError(String(e)); }
  }
  async function saveEditedCopy(id: string) {
    try {
      const dest = await invoke<string | null>("choose_folder"); if (!dest) return;
      const out = await invoke<string>("save_edited_copy", { assetId: id, dest });
      setScanMessage(`Saved the edited copy as ${out.split("/").pop()}.`);
    } catch (e) { setError(String(e)); }
  }
  async function trashIds(ids: string[]) {
    try {
      const r = await invoke<{ done: number; failed: string[] }>("trash_assets", { ids });
      setAlbumDialog(null); setSelected(new Set()); setSelecting(false);
      if (viewingId && ids.includes(viewingId)) {
        const i = viewList.findIndex(a => a.id === viewingId);
        const next = viewList.find((a, j) => j !== i && !ids.includes(a.id) && j > i) ?? [...viewList].reverse().find((a, j) => !ids.includes(a.id) && viewList.length - 1 - j < i);
        setViewingId(next ? next.id : null);
      }
      await reload(); void refreshAlbums();
      setScanMessage(`Moved ${r.done.toLocaleString()} ${r.done === 1 ? "item" : "items"} to the Trash.`);
      if (r.failed.length) setError(`${r.failed.length} could not be moved: ${r.failed[0]}`);
    } catch (e) { setError(String(e)); }
  }

  async function removeSelectionFromAlbum() {
    if (!albumId || !selected.size) return;
    try { await invoke("remove_from_album", { albumId, ids: [...selected] }); setSelected(new Set()); setSelecting(false); await reload(); void refreshAlbums(); } catch (e) { setError(String(e)); }
  }
  function pick(a: Asset, shift: boolean) {
    const anchor = lastPicked.current ? assets.findIndex(x => x.id === lastPicked.current) : -1, here = assets.findIndex(x => x.id === a.id);
    setSelected(cur => {
      const next = new Set(cur);
      if (shift && anchor >= 0 && here >= 0) { for (let i = Math.min(anchor, here); i <= Math.max(anchor, here); i++) next.add(assets[i].id); }
      else if (next.has(a.id)) next.delete(a.id); else next.add(a.id);
      return next;
    });
    lastPicked.current = a.id;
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
      scanningRef.current = true; setScanning(true); setScanMessage("Scanning folder and preparing previews…"); setError("");
      const result = await invoke<ScanResult>("scan_source", { sourceId: id });
      setScanMessage(`Scan complete: ${result.indexed} indexed, ${result.skipped} unchanged, ${result.errors} errors.`);
      await reload();
    } catch (e) { setError(String(e)); }
    finally { scanningRef.current = false; setScanning(false); }
  }
  async function rescan(targets: Source[], silent = false) {
    if (scanningRef.current || !targets.length) return;
    scanningRef.current = true; setScanning(true); if (!silent) setError("");
    const done: string[] = [], failed: string[] = [];
    let changed = 0;
    for (const source of targets) {
      if (!silent) setScanMessage(`Scanning ${source.name}…`);
      try {
        const result = await invoke<ScanResult>("scan_source", { sourceId: source.id });
        changed += result.indexed;
        done.push(`${source.name}: ${result.indexed} indexed, ${result.skipped} unchanged, ${result.errors} errors.`);
      } catch (e) { failed.push(`${source.name}: ${String(e)}`); }
    }
    await reload();
    if (silent) setScanMessage(changed ? `Library updated: ${changed} new or changed ${changed === 1 ? "item" : "items"}.` : "");
    else setScanMessage(done.join(" "));
    if (failed.length && !silent) setError(failed.join(" "));
    scanningRef.current = false; setScanning(false);
  }
  const sourcesRef = useRef<Source[]>([]);
  useEffect(() => { sourcesRef.current = sources; }, [sources]);
  const startupScan = useRef(false);
  useEffect(() => {
    // Pick up anything added to the folders while Lumen was closed.
    if (native && loaded && sources.length && !startupScan.current) { startupScan.current = true; void rescan(sources, true); }
  }, [native, loaded, sources]);
  useEffect(() => {
    if (!native) return;
    const stop = listen<string[]>("library-changed", event => {
      const hit = sourcesRef.current.filter(s => event.payload.includes(s.id));
      if (hit.length) void rescan(hit, true);
    });
    return () => { void stop.then(off => off()); };
  }, [native]);
  const filteredSources = useMemo(() => sources.filter(s => s.name.toLowerCase().includes(query.toLowerCase())), [sources, query]);

  const timelineActive = active === "Library" || active === "Timeline" || active === "Favorites" || (active === "Albums" && (albumId !== null || smart !== null)) || (active === "People" && personId !== null) || (active === "Places" && placeScope !== null);

  const openMemory = (group: MemoryGroup, start = 0) => { setViewOverride(group.items); setViewingId(group.items[start]?.id ?? null); };
  const ago = (year: number) => { const n = new Date().getFullYear() - year; return n === 1 ? "1 year ago" : `${n} years ago`; };
  const memoriesStrip = active === "Library" && !search && memories.length > 0 ? <div className="memories-strip">
    <h3><Sparkles size={15}/> On this day</h3>
    <div className="memory-cards">{memories.slice(0, 8).map(g => <button key={g.year} className="memory-card" onClick={() => openMemory(g)}>
      <Thumb asset={g.items[0]}/><span className="memory-label"><b>{ago(g.year)}</b><small>{g.year} · {g.total} {g.total === 1 ? "photo" : "photos"}</small></span></button>)}</div></div> : null;
  const memoriesView = memories.length ? <div className="memories-page">
    <p className="muted">Photos taken on {new Date().toLocaleDateString(undefined, { month: "long", day: "numeric" })} in earlier years. Only photos with a real capture date are used.</p>
    {memories.map(g => <section key={g.year} className="memory-section"><h3>{ago(g.year)} <small>{g.year}</small></h3>
      <div className="photo-grid">{g.items.map((a, i) => <button className="photo-tile" key={a.id} onClick={() => openMemory(g, i)} title={a.filename}><Thumb asset={a}/></button>)}</div></section>)}
  </div> : <div className="library-empty"><Sparkles size={30}/><h2>No memories for today</h2><p>When photos from this date exist in earlier years, they show up here and at the top of your Library.</p></div>;

  const analysisNote = analysis && !analysis.available ? "Finding people and what is in your photos needs the Mac app (it uses Apple’s on-device Vision)."
    : analysis && analysis.done < analysis.total ? `Lumen is still looking at your photos (${analysis.done.toLocaleString()} of ${analysis.total.toLocaleString()}). This runs quietly in the background and everything stays on this Mac.` : "";
  const peopleView = <div className="people">
    <div className="albums-head"><h2>People</h2><label className="check-label"><input type="checkbox" checked={showHiddenPeople} onChange={e => setShowHiddenPeople(e.target.checked)}/> Show hidden</label></div>
    {analysisNote && <p className="muted small">{analysisNote}</p>}
    {people.length ? <div className="people-grid">{people.map(pr => <button key={pr.id} className={`person-card ${pr.hidden ? "is-hidden" : ""}`} onClick={() => setPersonId(pr.id)}>
      <div className="person-face">{pr.cover ? <img src={convertFileSrc(pr.cover)} alt="" loading="lazy"/> : <Users size={28}/>}</div>
      <b>{pr.name ?? "Add name"}</b><small>{pr.count.toLocaleString()} {pr.count === 1 ? "photo" : "photos"}</small></button>)}</div>
      : <div className="library-empty"><Users size={30}/><h2>No people yet</h2><p>A person appears here once their face shows up in at least two photos. Name them, merge duplicates, and fix mistakes from here.</p></div>}
  </div>;

  const [countryFilter, setCountryFilter] = useState("");
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [tile, setTile] = useState<number>(() => { try { const t = Number(localStorage.getItem("lumen.tile")); return t >= 100 && t <= 280 ? t : 155; } catch { return 155; } });
  useEffect(() => { document.documentElement.style.setProperty("--tile", `${tile}px`); try { localStorage.setItem("lumen.tile", String(tile)); } catch { /* preference only */ } }, [tile]);
  useEffect(() => { if (active === "Settings") void invoke<AppInfo>("app_info").then(setInfo, () => {}); }, [active]);
  const shownPlaces = (placesData?.places ?? []).filter(p => !countryFilter || p.country === countryFilter);
  const openPlace = (p: Place) => setPlaceScope({ scope: `place:${p.city}|${p.country}`, title: `${p.city}, ${p.country}` });
  const placesView = <div className="places">
    <div className="albums-head"><h2>Places</h2></div>
    {placesData && placesData.places.length ? <>
      <WorldMap places={shownPlaces} onPick={openPlace}/>
      <div className="chips country-chips"><button className={`chip ${countryFilter === "" ? "on" : ""}`} onClick={() => setCountryFilter("")}>All countries</button>{placesData.countries.map(c => <button key={c.country} className={`chip ${countryFilter === c.country ? "on" : ""}`} onClick={() => setCountryFilter(c.country)}>{c.country} · {c.count.toLocaleString()}</button>)}</div>
      <div className="album-grid">{shownPlaces.map(p => <button key={`${p.city}|${p.country}`} className="album-card" onClick={() => openPlace(p)}>
        {p.cover ? <img src={convertFileSrc(p.cover)} alt="" loading="lazy"/> : <div className="album-empty-cover"><MapPin size={28}/></div>}
        <b>{p.city}</b><small>{p.country} · {p.count.toLocaleString()} {p.count === 1 ? "photo" : "photos"}</small></button>)}</div>
      {placesData.unplaced > 0 && <p className="muted small">{placesData.unplaced.toLocaleString()} photos have no location. Places come from the GPS your camera or phone saved in each photo, and they are named on this Mac without sending anything anywhere.</p>}
    </> : <div className="library-empty"><MapPin size={30}/><h2>No places yet</h2><p>Photos taken with location turned on show up here, named by the nearest town. Nothing leaves this Mac.</p></div>}
  </div>;

  async function clearPreviews() {
    try { const n = await invoke<number>("clear_previews"); setScanMessage(`Removed ${n.toLocaleString()} previews. Making them again…`); void rescan(sources); void invoke<AppInfo>("app_info").then(setInfo, () => {}); } catch (e) { setError(String(e)); }
  }
  async function reanalyze() {
    try { await invoke("reanalyze_everything"); void refreshAnalysis(); setScanMessage("Lumen will look at every photo again in the background."); } catch (e) { setError(String(e)); }
  }
  const settingsView = <div className="settings">
    <section className="settings-card"><h3>Your library</h3>
      <p className="muted">{stats.assets.toLocaleString()} photos and videos from {stats.sources} {stats.sources === 1 ? "folder" : "folders"}. Lumen only reads them; your originals are never moved, changed or uploaded.</p>
      <div className="settings-actions"><button className="secondary-button has-label" onClick={addFolder} disabled={scanning}><Plus size={15}/> Add a folder</button><button className="secondary-button has-label" onClick={() => void rescan(sources)} disabled={scanning || !sources.length}><RefreshCw size={15}/> Rescan everything</button><button className="secondary-button has-label" onClick={() => go("Sources")}><HardDrive size={15}/> Manage folders</button></div></section>
    <section className="settings-card"><h3>How photos look</h3>
      <div className="setting-row"><span>Group by</span><div className="segmented" role="group" aria-label="Default grouping">{GRAINS.map(g => <button key={g.id} className={grain === g.id ? "selected" : ""} onClick={() => changeGrain(g.id)}>{g.label}</button>)}</div></div>
      <div className="setting-row"><span>Layout</span><div className="segmented" role="group" aria-label="Layout"><button className={view === "grid" ? "selected" : ""} onClick={() => changeView("grid")}>Grid</button><button className={view === "list" ? "selected" : ""} onClick={() => changeView("list")}>List</button></div></div>
      <div className="setting-row"><span>Picture size</span><input type="range" min={100} max={280} step={10} value={tile} onChange={e => setTile(Number(e.target.value))} aria-label="Picture size"/></div></section>
    <section className="settings-card"><h3>Finding people and things</h3>
      <p className="muted">{info && !info.analysis_available ? "This needs the Mac app, which uses Apple’s on-device Vision for what is in a photo." : analysis ? (analysis.done >= analysis.total ? `All ${analysis.total.toLocaleString()} photos have been looked at.` : `${analysis.done.toLocaleString()} of ${analysis.total.toLocaleString()} photos looked at${analysis.paused ? " (paused)" : ""}.`) : "…"} Faces are recognised with a model that runs on this Mac{info?.face_model_ready ? " (downloaded)" : " (downloaded the first time it is needed, about 130 MB)"}.</p>
      <div className="settings-actions">{analysis && analysis.done < analysis.total && <button className="secondary-button has-label" onClick={() => { void invoke("set_analysis_paused", { paused: !analysis.paused }).then(refreshAnalysis); }}>{analysis.paused ? <><PlayIcon size={14}/> Resume</> : <><Pause size={14}/> Pause</>}</button>}<button className="secondary-button has-label" onClick={() => void reanalyze()}><Wand2 size={15}/> Look at every photo again</button></div>
      <p className="muted small">Face recognition uses InsightFace models, which are for personal, non-commercial use.</p></section>
    <section className="settings-card"><h3>Storage</h3>
      <p className="muted">Previews: {info ? `${info.preview_count.toLocaleString()} files, ${formatBytes(info.preview_bytes)}` : "…"}. They can always be made again.</p>
      <p className="muted small mono">{info?.data_dir}</p>
      <div className="settings-actions"><button className="secondary-button has-label" onClick={() => void clearPreviews()} disabled={scanning}><Trash2 size={15}/> Clear previews</button><button className="secondary-button has-label" onClick={() => void invoke("reveal_data_folder")}><FolderOpen size={15}/> Show data folder</button></div></section>
    <section className="settings-card"><h3>Keyboard</h3>
      <dl className="shortcuts">{[["⌘K", "Search"], ["← →", "Previous / next photo in the viewer"], ["F", "Full screen"], ["I", "Photo details"], ["L", "Favorite"], ["Space", "Play or pause the slideshow"], ["E", "Edit (rotate, brightness, contrast, color)"], ["+  −  0", "Zoom in, out, reset"], ["Esc", "Close the viewer"]].map(([k, d]) => <div key={k}><dt><kbd>{k}</kbd></dt><dd>{d}</dd></div>)}</dl></section>
    <section className="settings-card"><h3>About</h3><p className="muted">Lumen {info?.version ?? ""} — a private photo library that lives on your Mac. Nothing is uploaded; place names, faces and search all work on this computer.</p></section>
  </div>;

  const albumsView = <div className="albums">
    <div className="albums-head"><h2>Your albums</h2><button className="primary-button" onClick={() => { setDialogName(""); setAlbumDialog({ kind: "create" }); }}><Plus size={16}/> New album</button></div>
    {albums.length ? <div className="album-grid">{albums.map(al => <button key={al.id} className="album-card" onClick={() => setAlbumId(al.id)}>
      {al.cover ? <img src={convertFileSrc(al.cover)} alt="" loading="lazy"/> : <div className="album-empty-cover"><FolderHeart size={28}/></div>}
      <b>{al.name}</b><small>{al.count.toLocaleString()} {al.count === 1 ? "item" : "items"}</small></button>)}</div>
      : <div className="library-empty"><FolderHeart size={30}/><h2>No albums yet</h2><p>Create an album, then add photos to it from the Library with Select, or from the viewer.</p></div>}
    {suggested.length > 0 && <><div className="albums-head suggested-head"><h2><Wand2 size={15}/> Suggested for you</h2></div>
      <p className="muted small">Lumen grouped these from what is in your photos and when they were taken. Open one to look, and save it if you like it.</p>
      <div className="album-grid">{suggested.map(sg => <button key={sg.key} className="album-card" onClick={() => setSmart(sg)}>
        {sg.cover ? <img src={convertFileSrc(sg.cover)} alt="" loading="lazy"/> : <div className="album-empty-cover"><Wand2 size={28}/></div>}
        <b>{sg.title}</b><small>{sg.kind === "event" ? "Trip or event · " : ""}{sg.count.toLocaleString()} photos</small></button>)}</div></>}
  </div>;

  const duplicatesView = dups.length ? <div className="dups">
    <p className="muted">These files are exact copies of each other (identical contents). Lumen only shows them — nothing is deleted.</p>
    {dups.map(g => <section key={g.sha256} className="dup-group"><h3>{g.items.length} identical files</h3>
      <div className="dup-items">{g.items.map(a => <button key={a.id} className="dup-item" onClick={() => setViewingId(a.id)}><div className="dup-thumb"><Thumb asset={a}/></div><b>{a.filename}</b><small>{a.sort_date?.slice(0, 10) ?? ""}</small></button>)}</div></section>)}
  </div> : <div className="library-empty"><Copy size={30}/><h2>No duplicates found</h2><p>No two files in your library have identical contents.</p></div>;

  return <div className="app-shell">
    <aside className="sidebar">
      <div className="brand"><img className="brand-mark" src="/logo.svg" alt="" width="32" height="32"/><span>LUMEN</span></div>
      <div className="sidebar-label">LIBRARY</div>
      <nav>{nav.map(item => <button key={item.label} className={`nav-item ${active === item.label ? "selected" : ""}`} onClick={() => go(item.label)}><item.icon size={17}/><span>{item.label}</span>{item.label === "Library" && <span className="nav-count">{stats.assets.toLocaleString()}</span>}</button>)}</nav>
      <div className="sidebar-label source-heading">SOURCES <button title="Add folder" onClick={addFolder}><Plus size={15}/></button></div>
      <div className="source-list">{sources.map(s => <button className="source-item" key={s.id} onClick={() => { setActive("Sources"); setQuery(""); }}><HardDrive size={15}/><span title={s.root_path}>{s.name}</span><i className={s.status === "online" ? "online" : ""}/></button>)}
      {!sources.length && <p className="muted small">No sources connected yet.</p>}</div>
      <div className="sidebar-bottom">{analysis?.available && analysis.done < analysis.total && <div className="analysis-pill" title="Lumen is finding people and what is in your photos, on this Mac only."><span>{analysis.paused ? "Paused" : "Understanding photos"} · {analysis.done.toLocaleString()}/{analysis.total.toLocaleString()}</span><button onClick={() => { void invoke("set_analysis_paused", { paused: !analysis.paused }).then(refreshAnalysis); }} aria-label={analysis.paused ? "Resume" : "Pause"}>{analysis.paused ? <PlayIcon size={12}/> : <Pause size={12}/>}</button><i style={{ width: `${Math.round(analysis.done * 100 / Math.max(1, analysis.total))}%` }}/></div>}<div className="privacy"><ShieldCheck size={15}/><span>Your originals stay where they are.</span></div><button className={`nav-item ${active === "Settings" ? "selected" : ""}`} onClick={() => setActive("Settings")}><Settings size={17}/>Settings</button></div>
    </aside>
    <main className="main">
      <header className="topbar"><div className="breadcrumb">{active}<ChevronDown size={14}/></div><div className="top-actions"><div className="search"><Search size={16}/><input ref={searchInput} value={query} onChange={e=>setQuery(e.target.value)} placeholder="Search — try “beach”, “Nairobi”, “December 2022” or a name"/><kbd>⌘ K</kbd></div><button className="icon-button" title="Rescan sources" disabled={scanning} onClick={() => void rescan(sources)}><RefreshCw size={16}/></button><button className="avatar">L</button></div></header>
      <section className="content">
        <div className="page-heading"><div><div className="eyebrow">YOUR PHOTOGRAPHIC WORLD</div><h1>{active === "Albums" && currentAlbum ? currentAlbum.name : active === "Albums" && smart ? smart.title : active === "People" && currentPerson ? (currentPerson.name ?? "Unnamed person") : active === "Places" && placeScope ? placeScope.title : active}</h1><p className="subtitle">{scope === "all" ? `${stats.assets.toLocaleString()} photos and videos · ${stats.sources} connected sources` : `${total.toLocaleString()} ${total === 1 ? "photo or video" : "photos and videos"}`}</p></div><div className="heading-actions">{timelineActive && <><div className="segmented" role="group" aria-label="Group photos by">{GRAINS.map(g => <button key={g.id} className={grain === g.id ? "selected" : ""} aria-pressed={grain === g.id} onClick={() => changeGrain(g.id)}>{g.label}</button>)}</div><button className={`secondary-button ${view === "grid" ? "selected" : ""}`} title="Grid view" aria-pressed={view === "grid"} onClick={() => changeView("grid")}><LayoutGrid size={16}/></button><button className={`secondary-button ${view === "list" ? "selected" : ""}`} title="List view" aria-pressed={view === "list"} onClick={() => changeView("list")}><List size={16}/></button></>}{timelineActive && assets.length > 0 && <button className={`secondary-button has-label ${selecting ? "selected" : ""}`} onClick={() => { setSelecting(v => !v); setSelected(new Set()); }} title="Select photos" aria-pressed={selecting}><CheckSquare size={16}/> Select</button>}<button className="primary-button" onClick={addFolder}><Plus size={16}/> Add source</button></div></div>
        {selecting && <div className="select-bar"><b>{selected.size.toLocaleString()} selected</b><span className="muted small">Click to select, Shift-click for a range</span><div className="spacer"/><button className="secondary-button has-label" disabled={!selected.size} onClick={() => void setFavorite([...selected], true)}><Heart size={15}/> Favorite</button><button className="secondary-button has-label" disabled={!selected.size} onClick={() => void setFavorite([...selected], false)}>Unfavorite</button><button className="secondary-button has-label" disabled={!selected.size} onClick={() => setPickerIds([...selected])}><FolderPlus size={15}/> Add to album</button><button className="secondary-button has-label" disabled={!selected.size} onClick={() => void exportIds([...selected])}><Download size={15}/> Export</button><button className="secondary-button has-label" disabled={!selected.size} onClick={() => setAlbumDialog({ kind: "trash", ids: [...selected] })}><Trash2 size={15}/> Trash</button>{albumId && <button className="secondary-button has-label" disabled={!selected.size} onClick={() => void removeSelectionFromAlbum()}>Remove from album</button>}{personId && active === "People" && <button className="secondary-button has-label" disabled={!selected.size} onClick={() => void removeSelectionFromPerson()}>This isn’t them</button>}<button className="secondary-text" onClick={() => { setSelecting(false); setSelected(new Set()); }}>Done</button></div>}
        {active === "Albums" && smart && <div className="album-bar"><button className="secondary-text" onClick={() => setSmart(null)}><ArrowLeft size={15}/> All albums</button><span className="muted small"><Wand2 size={13}/> Suggested album · {smart.subtitle}</span><div className="spacer"/><button className="primary-button" onClick={() => { setDialogName(smart.title); setAlbumDialog({ kind: "save-smart", title: smart.title, scope: smart.key }); }}><FolderPlus size={15}/> Save as album</button></div>}
        {active === "Places" && placeScope && <div className="album-bar"><button className="secondary-text" onClick={() => setPlaceScope(null)}><ArrowLeft size={15}/> All places</button><div className="spacer"/><button className="secondary-button has-label" onClick={() => { setDialogName(placeScope.title); setAlbumDialog({ kind: "save-smart", title: placeScope.title, scope: placeScope.scope }); }}><FolderPlus size={14}/> Save as album</button></div>}
        {active === "People" && personId && <div className="album-bar"><button className="secondary-text" onClick={() => setPersonId(null)}><ArrowLeft size={15}/> All people</button><div className="spacer"/>{currentPerson && <><button className="secondary-button has-label" onClick={() => { setDialogName(currentPerson.name ?? ""); setAlbumDialog({ kind: "rename-person", person: currentPerson }); }}><Pencil size={14}/> {currentPerson.name ? "Rename" : "Add name"}</button><button className="secondary-button has-label" onClick={() => setAlbumDialog({ kind: "merge-person", person: currentPerson })}><Merge size={14}/> Merge with…</button><button className="secondary-button has-label" onClick={() => { setDialogName(currentPerson.name ?? ""); setAlbumDialog({ kind: "save-smart", title: currentPerson.name ?? "", scope: `person:${currentPerson.id}` }); }}><FolderPlus size={14}/> Save as album</button><button className="secondary-button has-label" onClick={() => void hidePerson(currentPerson, !currentPerson.hidden)}><EyeOff size={14}/> {currentPerson.hidden ? "Unhide" : "Hide"}</button></>}</div>}
        {active === "Albums" && currentAlbum && <div className="album-bar"><button className="secondary-text" onClick={() => setAlbumId(null)}><ArrowLeft size={15}/> All albums</button><div className="spacer"/><button className="secondary-button has-label" onClick={() => { setDialogName(currentAlbum.name); setAlbumDialog({ kind: "rename", album: currentAlbum }); }}><Pencil size={14}/> Rename</button><button className="secondary-button has-label" onClick={() => setAlbumDialog({ kind: "delete", album: currentAlbum })}><Trash2 size={14}/> Delete album</button></div>}
        {error && <div className="notice error">{error}</div>}
        {scanMessage && <div className="notice">{scanning ? "⏳ " : "✓ "}{scanMessage}</div>}
        {active === "Sources" ? <div className="source-management"><h2>Connected sources</h2>{filteredSources.map(s=><div className="source-row" key={s.id}><HardDrive/><div><b>{s.name}</b><small>{s.root_path}</small></div><span>{s.status}</span><button className="secondary-button" disabled={scanning} onClick={() => void rescan([s])} title="Scan source"><RefreshCw size={15}/></button><button className="secondary-button" disabled={scanning} onClick={() => setRemoving(s)} title="Remove source"><Trash2 size={15}/></button></div>)}</div> : timelineActive ? (native && !loaded ? null : assets.length ? <>{memoriesStrip}{groupAssets(assets, grain).map(group => <section className="date-group" key={group.key} data-newest={group.items[0].sort_date?.slice(0, 7) ?? ""} data-oldest={group.key === "unknown" ? "" : group.items[group.items.length - 1].sort_date?.slice(0, 7) ?? ""}><h3 className="date-header">{group.label}</h3><div className={view === "grid" ? "photo-grid" : "photo-list"}>{group.items.map(a => <button className={`photo-tile ${selected.has(a.id) ? "picked" : ""}`} key={a.id} onClick={e => selecting ? pick(a, e.shiftKey) : setViewingId(a.id)} title={`${a.filename}${a.sort_date ? ` · ${a.sort_date.slice(0, 16)}${a.date_source === "filename" ? " (from filename)" : a.date_source === "modified" ? " (file date)" : ""}` : ""}`}><Thumb asset={a}/><span className={`tile-heart ${a.favorite ? "on" : ""}`} role="button" aria-label={a.favorite ? "Remove from favorites" : "Add to favorites"} onClick={e => { e.stopPropagation(); void setFavorite([a.id], !a.favorite); }}><Heart size={14} fill={a.favorite ? "currentColor" : "none"}/></span>{selecting && <i className={`tile-check ${selected.has(a.id) ? "on" : ""}`}>{selected.has(a.id) && <Check size={13}/>}</i>}{a.media_type === "video" && <em className="video-badge"><Play size={10} fill="currentColor"/>{formatDuration(a.duration_seconds)}</em>}<span>{a.filename}</span>{view === "list" && <time>{a.sort_date ?? ""}</time>}</button>)}</div></section>)}{assets.length < total && <div ref={sentinel} className="load-more"><button onClick={() => void loadMore()}>Load more ({assets.length.toLocaleString()} of {total.toLocaleString()})</button></div>}</> : scope !== "all" && !search ? <div className="library-empty">{active === "Favorites" ? <><Heart size={30}/><h2>No favorites yet</h2><p>Click the heart on any photo or video, or press L while viewing it.</p></> : <><FolderHeart size={30}/><h2>This album is empty</h2><p>In the Library, choose Select, pick some photos and use Add to album.</p></>}</div> : stats.assets ? <div className="library-empty"><Search size={30}/><h2>No matches for “{search}”</h2><p>Try a different filename.</p></div> : <div className="welcome"><div className="welcome-art"><div className="art-orb orb-one"/><div className="art-orb orb-two"/><div className="art-photo"><ImagePlus size={35}/><span>YOUR PHOTOS</span></div></div><h2>{scanning ? "Building your photo catalogue…" : "Your photos, finally together."}</h2><p>Connect your photo folders. Lumen scans nested folders, reads available metadata and generates previews while leaving original files where they are.</p><button className="primary-button large" onClick={addFolder} disabled={scanning}><Plus size={17}/> {scanning ? "Scanning…" : "Connect a photo folder"}</button><div className="welcome-foot"><ShieldCheck size={15}/> Read-only catalogue · Originals are never moved</div><div className="source-options"><div><HardDrive size={18}/><b>Mac folders</b><span>Recursive indexing available</span></div><div><Images size={18}/><b>Apple Photos</b><span>Native connector not yet implemented</span><em>Next milestone</em></div><div><FolderHeart size={18}/><b>External drives</b><span>Folder scanning when mounted</span><em>Next milestone</em></div></div></div>) : active === "Memories" ? memoriesView : active === "People" ? peopleView : active === "Places" ? placesView : active === "Settings" ? settingsView : active === "Albums" ? albumsView : inDuplicates ? duplicatesView : <div className="library-empty"><Sparkles size={30}/><h2>{active} is coming next</h2><p>The catalogue and indexing foundation is being built first.</p></div>}
      </section>
    </main>
    {timelineActive && assets.length > 0 && buckets.length > 1 && <nav className="scrubber" aria-label="Jump to date">
      {buckets.filter(b => b.month).map((b, i, all) => {
        const year = b.month.slice(0, 4), firstOfYear = i === 0 || all[i - 1].month.slice(0, 4) !== year;
        const label = new Date(Number(year), Number(b.month.slice(5, 7)) - 1, 1).toLocaleDateString(undefined, { month: "long", year: "numeric" });
        return <button key={b.month} className={`scrub-month ${currentMonth === b.month ? "current" : ""}`} style={{ flexGrow: Math.max(1, Math.sqrt(b.count)) }} title={`${label} · ${b.count.toLocaleString()}`} onClick={() => setJump(b.month)}>{firstOfYear && <span className="scrub-year">{year}</span>}</button>;
      })}
    </nav>}
    {viewing && <Viewer asset={viewing} position={viewIndex} total={viewTotal} onClose={() => setViewingId(null)} refreshKey={infoKey}
      onOpenPerson={openPersonFromViewer} onExport={() => void exportIds([viewing.id])} onTrash={() => setAlbumDialog({ kind: "trash", ids: [viewing.id] })} onSaveCopy={() => saveEditedCopy(viewing.id)}
      onFavorite={() => void setFavorite([viewing.id], !viewing.favorite)} onAddToAlbum={() => setPickerIds([viewing.id])}
      onPrev={viewIndex > 0 ? () => setViewingId(viewList[viewIndex - 1].id) : null}
      onNext={viewIndex < viewList.length - 1 ? () => setViewingId(viewList[viewIndex + 1].id) : null}/>}
    {pickerIds && <div className="modal-backdrop" onClick={() => setPickerIds(null)}><div className="modal" role="dialog" aria-modal="true" onClick={e => e.stopPropagation()}>
      <h2>Add {pickerIds.length === 1 ? "to album" : `${pickerIds.length} items to album`}</h2>
      <div className="picker-list">{albums.map(al => <button key={al.id} className="picker-item" onClick={() => void addToAlbum(al, pickerIds)}><FolderHeart size={16}/><span>{al.name}</span><small>{al.count}</small></button>)}{!albums.length && <p className="muted small">No albums yet — create the first one below.</p>}</div>
      <form className="inline-form" onSubmit={e => { e.preventDefault(); if (dialogName.trim()) void createAlbum(dialogName, pickerIds); }}>
        <input autoFocus value={dialogName} onChange={e => setDialogName(e.target.value)} placeholder="New album name"/><button className="primary-button" disabled={!dialogName.trim()}>Create &amp; add</button></form>
      <div className="modal-actions"><button className="secondary-text" onClick={() => setPickerIds(null)}>Cancel</button></div></div></div>}
    {albumDialog && <div className="modal-backdrop" onClick={() => setAlbumDialog(null)}><div className="modal" role="dialog" aria-modal="true" onClick={e => e.stopPropagation()}>
      {albumDialog.kind === "trash" ? <><h2>Move {albumDialog.ids.length === 1 ? "this item" : `${albumDialog.ids.length.toLocaleString()} items`} to the Trash?</h2><p>The original {albumDialog.ids.length === 1 ? "file is" : "files are"} moved to the Trash on your Mac and disappear from Lumen. You can put {albumDialog.ids.length === 1 ? "it" : "them"} back from the Trash in Finder.</p>
        <div className="modal-actions"><button className="secondary-text" autoFocus onClick={() => setAlbumDialog(null)}>Cancel</button><button className="danger-button" onClick={() => void trashIds(albumDialog.ids)}>Move to Trash</button></div></>
      : albumDialog.kind === "delete" ? <><h2>Delete “{albumDialog.album.name}”?</h2><p>Only the album is removed. Its photos stay in your library and on disk.</p>
        <div className="modal-actions"><button className="secondary-text" autoFocus onClick={() => setAlbumDialog(null)}>Cancel</button><button className="danger-button" onClick={() => void deleteAlbum(albumDialog.album)}>Delete album</button></div></>
      : albumDialog.kind === "merge-person" ? <><h2>Merge {albumDialog.person.name ?? "this person"} with…</h2><p className="muted small">Choose who they really are. All their photos move to that person.</p>
        <div className="picker-list">{people.filter(o => o.id !== albumDialog.person.id).map(o => <button key={o.id} className="picker-item" onClick={() => void mergePerson(albumDialog.person, o)}>{o.cover ? <img className="mini-face" src={convertFileSrc(o.cover)} alt=""/> : <Users size={16}/>}<span>{o.name ?? "Unnamed"}</span><small>{o.count}</small></button>)}{people.length < 2 && <p className="muted small">There is nobody else to merge with yet.</p>}</div>
        <div className="modal-actions"><button className="secondary-text" onClick={() => setAlbumDialog(null)}>Cancel</button></div></>
      : <form onSubmit={e => {
          e.preventDefault(); if (!dialogName.trim() && albumDialog.kind !== "rename-person") return;
          const d = albumDialog;
          if (d.kind === "create") void createAlbum(dialogName); else if (d.kind === "rename") void renameAlbum(d.album, dialogName);
          else if (d.kind === "save-smart") void saveSmartAsAlbum(dialogName, d.scope); else if (d.kind === "rename-person") void renamePerson(d.person, dialogName);
        }}>
        <h2>{albumDialog.kind === "create" ? "New album" : albumDialog.kind === "rename" ? "Rename album" : albumDialog.kind === "save-smart" ? "Save as album" : "Who is this?"}</h2>
        {albumDialog.kind === "save-smart" && <p className="muted small">Makes a regular album from these photos as they are now. You can add or remove photos afterwards.</p>}
        <div className="inline-form"><input autoFocus value={dialogName} onChange={e => setDialogName(e.target.value)} placeholder={albumDialog.kind === "rename-person" ? "Name" : "Album name"}/></div>
        <div className="modal-actions"><button type="button" className="secondary-text" onClick={() => setAlbumDialog(null)}>Cancel</button><button className="primary-button" disabled={albumDialog.kind !== "rename-person" && !dialogName.trim()}>{albumDialog.kind === "create" ? "Create" : "Save"}</button></div></form>}
    </div></div>}
    {removing && <div className="modal-backdrop" onClick={() => setRemoving(null)}><div className="modal" role="dialog" aria-modal="true" onClick={e => e.stopPropagation()}><h2>Remove “{removing.name}” from Lumen?</h2><p>Its photos will disappear from your library unless another source also contains them. No files in <code>{removing.root_path}</code> will be deleted or changed.</p><div className="modal-actions"><button className="secondary-text" autoFocus onClick={() => setRemoving(null)}>Cancel</button><button className="danger-button" onClick={() => void removeSource(removing)}>Remove source</button></div></div></div>}
  </div>;
}