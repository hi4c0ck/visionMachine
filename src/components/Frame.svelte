<script lang="ts">
	import { APP_CONSTANTS } from '$constants';
	import { invoke, isTauri } from '@tauri-apps/api/core';
	import type { ProviderKind, Settings, SideStopRow, SideStops } from '$types';
	import type { ProviderStatusSnapshot } from '$lib/settings/guards';
	import ProviderStatus from './Settings/ProviderStatus.svelte';
	import FrameCarousel from './FrameCarousel.svelte';
	import WindowControls from './WindowControls.svelte';
	import ChromeIcon from './ChromeIcon.svelte';

	let {
		userName,
		selectedTheme,
		layoutMode,
		showWelcome,
		onlogout,
		onthemeChange,
		onlayoutChange,
		video = null,
		fps = null,
		totalFrames = null,
		carouselFrame = 0,
		oncarouselSelect,
		onframeSelect,
		ruler = null,
		showRuler = false,
		providers = null,
		providerStatus = null,
		providerLoading = false,
		saveState = null,
		onopenprovidersettings,
		videoAspect = null,
		isSessionVideo = false,
		onplayoutside,
		sideStops = null,
		onchipclick = undefined,
		ontogglebins = undefined,
		binslabel = null,
		} = $props<{
		userName: string;
		selectedTheme: string;
		layoutMode: string;
		showWelcome: boolean;
		onlogout?: () => void;
		onthemeChange?: (theme: string) => void;
		onlayoutChange?: (mode: string) => void;
		/** The video to show in the top-panel preview (D9: native <video> +
		 *  play button, no ffmpeg). null = the empty placeholder state. */
		video?: { url: string; label: string } | null;
		/** Session fps — needed by the frame carousel for frame↔time math.
		 *  null/undefined = the carousel is disabled. */
		fps?: number | null;
		/** Total session frame count (8n+1) — the carousel's frame bounds. */
		totalFrames?: number | null;
		/** The shared selectedFrame — the carousel's center frame. */
		carouselFrame?: number;
		/** Advance the shared frame selection from the carousel (snaps to 8). */
		oncarouselSelect?: (frame: number) => void;
		/**
		 * Select a frame that is NOT snapped to the 8-grid (frame-step
		 * buttons in the top panel): moves the shared selectedFrame exactly,
		 * so the playback-mode preview and the global ruler can sit on any
		 * frame, not just carousel stops.
		 */
		onframeSelect?: (frame: number) => void;
		/** Tiny global frame ruler overlaid at the bottom edge of the
		 *  preview strip (frame ticks + playhead). null = nothing to show. */
		ruler?: { ticks: number[]; total: number; frame: number } | null;
		/** Render the global ruler strip. Off by default — it opts into a
		 * special mode in future development. */
		showRuler?: boolean;
		/** Provider settings for the status chip (Phase 4). null = chip hidden. */
		providers?: Settings['providers'] | null;
		/** Per-kind key-presence / configured snapshot (P6) for the chip. */
		providerStatus?: Record<ProviderKind, ProviderStatusSnapshot> | null;
		/**
		 * True while the active profile's settings are still in flight (P6b).
		 * Passed straight to the chip, which renders a neutral "Loading…"
		 * state instead of asserting key presence off the default-seeded
		 * snapshot. Defaults to false for backward compatibility.
		 */
		providerLoading?: boolean;
		/** Save state of the selected session for the topbar chip (S4).
		 *  null = chip hidden (no session selected). */
		saveState?: 'saved' | 'saving' | 'unsynced' | null;
		/** Open the settings modal at the Providers tab. */
		onopenprovidersettings?: () => void;
		/**
		 * Video aspect ratio (width/height) of the session video, derived from
		 * session orientation + resolution. e.g. 16/9 = 1.778, 9/16 = 0.5625.
		 * Passed to the frame carousel so it can size cards to the true aspect.
		 * null = fall back to the fixed 170px card width.
		 */
		videoAspect?: number | null;
		/**
		 * The preview is the composed full-session video (all pipes spliced),
		 * not a single pipe clip. Shows the "SESSION" badge so the two are
		 * never confused. (2d) */
		isSessionVideo?: boolean;
		/**
		 * "Play outside": open the current preview in the OS's default player
		 * (VLC / MPV / QuickTime). The parent owns the actual file path + the
		 * backend call; this just fires the intent. Absent = button hidden.
		 */
		onplayoutside?: () => void;
		/** Tag composition at the CURRENT selected frame (final-presets R2 rev2).
		 *  Pure view-model from Workspace; null = overlay hidden. */
		sideStops?: SideStops | null;
		/** Current-frame chip click → tag prompt modal (rev2). */
		onchipclick?: (row: SideStopRow) => void;
		/** Mobile Bins drawer toggle (final-presets R5). Button renders
		 *  only ≤900px; absent = no button. */
		ontogglebins?: () => void;
		/** Current project name shown on the mobile Bins button. */
		binslabel?: string | null;
		}>();

	const layouts = [
		{ id: 'landscape', label: 'Landscape', iconId: 'layout-landscape' },
		{ id: 'portrait', label: 'Portrait', iconId: 'layout-portrait' },
		{ id: 'single', label: 'Single', iconId: 'layout-single' },
	];

	let previewImage = $state<string | null>(null);

	// Help popover (S7): links into this project's own GitHub repo. The
	// Tauri `open_url` command allowlists exactly this tree; the browser
	// fallback (dev / plain-web) uses window.open below.
	const HELP_GUIDE_URL = 'https://github.com/hi4c0ck/visionMachine#readme';
	const HELP_RELEASES_URL = 'https://github.com/hi4c0ck/visionMachine/releases';
	const HELP_ISSUES_URL = 'https://github.com/hi4c0ck/visionMachine/issues';
	let helpOpen = $state(false);
	async function openHelpLink(url: string) {
		helpOpen = false;
		if (isTauri()) {
			try {
				await invoke('open_url', { input: { url } });
				return;
			} catch {
				/* fall through to window.open */
			}
		}
		window.open(url, '_blank', 'noopener,noreferrer');
	}

	// Top-panel video (D9): native <video> + a play/pause toggle. ffmpeg
	// (poster extraction etc.) is explicitly deferred.
	let videoEl = $state<HTMLVideoElement | null>(null);
	let videoPlaying = $state(false);

	// ── Fixed strip height ───────────────────────────────────────────────────
	// The top panel is a fixed 180px band for ANY preview, independent of the
	// video's aspect ratio. Earlier this band grew with portrait media
	// (PORTRAIT_MAX_W / aspect, up to ~460px) — switching sessions then
	// resized the top panel and shifted every panel below it. Phase decision:
	// no panel resizing; the video letterboxes into the fixed band via
	// object-fit:contain (full frame visible, no crop, no distortion).
	const stripH = 180;
	// The media URL is ready but the element hasn't finished its first load
	// (network still in flight or codec probing). While true the panel shows a
	// spinner instead of a dead 0:00 shell — clearing the element on each new
	// preview (below) means a freshly-assigned blob URL re-triggers canplay,
	// so this never gets stuck.
	let videoLoading = $state(false);

	function toggleVideoPlay() {
		const el = videoEl;
		if (!el) return;
		if (videoPlaying) {
			el.pause();
			videoPlaying = false;
		} else {
			el.play().then(() => {
				videoPlaying = true;
			}).catch(() => {});
		}
	}

	// Carousel-mode play toggle (rev2): the strip owns the <video> element
	// position, so read the element's own paused state instead of trusting
	// the playback-mode videoPlaying mirror.
	function toggleCarouselPlay() {
		const el = videoEl;
		if (!el) return;
		if (el.paused) {
			el.play().then(() => {
				videoPlaying = true;
			}).catch(() => {});
		} else {
			el.pause();
			videoPlaying = false;
		}
	}

	function resetVideoState() {
		videoEl = null; // force a fresh element on the next preview
		videoPlaying = false;
		videoLoading = false;
		// Leaving a dead preview also exits carousel mode — the center card
		// the carousel keeps parked on a frame no longer exists.
		mode = 'playback';
	}

	// ── Top-panel mode: playback ⇄ carousel (plan B3) ───────────────────────
	// The toggle never reloads the video source: carousel mode parks the SAME
	// <video> element on the shared selectedFrame (FrameCarousel binds it in
	// the center card) and adds decoded neighbor cards around it.
	let mode = $state<'playback' | 'carousel'>('playback');
	// The carousel needs the session's fps + frame bounds to be known.
	let carouselReady = $derived(video !== null && fps !== null && totalFrames !== null);

	// ── Frame stepping (top-panel ‹ 8 / 8 › buttons, plan B4) ────────────
	// Steps of 8 frames match the carousel grid and the arrow-key handler in
	// Workspace. These select the frame EXACTLY (no snap) via onframeSelect,
	// so in playback mode the <video> can park on any frame, not just 8n.
	const CAROUSEL_FRAME_STEP = 8;
	const canStepPrev = $derived(totalFrames !== null && (carouselFrame ?? 0) >= CAROUSEL_FRAME_STEP);
	const canStepNext = $derived(totalFrames !== null && (carouselFrame ?? 0) < (totalFrames - 1));

	function stepFrames(delta: number) {
		if (totalFrames === null) return;
		const next = Math.min(
			totalFrames - 1,
			Math.max(0, (carouselFrame ?? 0) + delta * CAROUSEL_FRAME_STEP)
		);
		onframeSelect?.(next);
		// Park the playback-mode <video> on the stepped frame (B4): the
		// time scrubber + readout below then reflect the step instead of
		// the video drifting away from the frame the user just picked.
		// Carousel mode manages its own element position, so never seek
		// there.
		if (mode === 'playback' && videoEl && fps !== null && !videoPlaying) {
			videoEl.currentTime = next / fps;
		}
	}

	function toggleMode() {
		if (!carouselReady) return;
		if (mode === 'playback') {
			// Entering carousel: park the live element on the 8-grid so the
			// center card shows a concrete frame, not a mid-step one.
			videoEl?.pause();
			mode = 'carousel';
			oncarouselSelect?.(Math.min(totalFrames! - 1, Math.round((carouselFrame || 0) / 8) * 8));
		} else {
			mode = 'playback';
		}
	}

	// ── Playback control cluster (2a/2b): loop, speed, time scrubber ─────
	// Operates on the native <video> (videoEl). The discrete frame world
	// (‹8/8›, arrow keys, frame ruler, carousel) is untouched — the
	// scrubber is a complementary *time* view of the same media. They
	// meet in one place: ontimeupdate mirrors the playhead into the shared
	// frame selection, so the top-right readout + global ruler stay
	// honest while the video plays.
	let loopEnabled = $state(false);
	let playbackRate = $state(1);
	let videoTime = $state(0);
	let videoDuration = $state(0);
	// 0.25× for slow-motion inspection of fast material.
	const SPEED_OPTIONS = [0.25, 0.5, 1, 1.5, 2];
	// Progress fill of the bottom-edge scrubber (0–100%). Feeds the CSS
	// custom property --scrub-pct that paints the hairline's filled part.
	const scrubPct = $derived(
		videoDuration > 0 ? `${Math.min(100, (videoTime / videoDuration) * 100).toFixed(2)}%` : '0%'
	);

	function formatTime(sec: number): string {
		if (!Number.isFinite(sec) || sec < 0) sec = 0;
		const m = Math.floor(sec / 60);
		const s = sec - m * 60;
		return `${m}:${s.toFixed(1).padStart(4, '0')}`;
	}

	function applySpeed(value: string) {
		const rate = Number(value);
		if (!Number.isFinite(rate) || rate <= 0) return;
		playbackRate = rate;
		if (videoEl) videoEl.playbackRate = rate;
	}

	function toggleLoop() {
		loopEnabled = !loopEnabled;
		if (videoEl) videoEl.loop = loopEnabled;
	}

	// 2b — scrub: seek the native element, mirror into videoTime so the
	// range input + readout track the pointer 1:1 (ontimeupdate would
	// fight the drag otherwise).
	function handleScrub(e: Event) {
		const el = videoEl;
		const t = Number((e.currentTarget as HTMLInputElement).value);
		if (el && Number.isFinite(t)) el.currentTime = t;
		videoTime = t;
	}

	// Playhead → shared frame selection. Only in playback mode (the
	// carousel owns the center frame itself). Clamped to the session's
	// frame space so the readout/ruler never run past the media.
	function handleTimeUpdate() {
		const el = videoEl;
		if (!el) return;
		videoTime = el.currentTime;
		if (fps !== null && totalFrames !== null && mode === 'playback') {
			const f = Math.min(totalFrames - 1, Math.max(0, Math.round(el.currentTime * fps)));
			onframeSelect?.(f);
		}
	}

	// ── Play outside (2a+) — hand the file to the OS default player. ────
	// The parent owns the on-disk path + the backend call; the button
	// only fires the intent.
	function handlePlayOutside() {
		onplayoutside?.();
	}

	// ── 2e — keyboard layer (Space / Esc). ─────────────────────────────
	// Global desktop-first shortcuts (design brief 4.4). Guards: never
	// steal keys from form controls / buttons (their own semantics win),
	// and Space only toggles in playback mode with a loaded video.
	$effect(() => {
		const videoPresent = video !== null;
		if (!videoPresent) return;
		function onKey(e: KeyboardEvent) {
			// Help popover (S7) owns Escape first — before the form-control
			// guard below, since focus may sit on the help/menu buttons.
			if (e.key === 'Escape' && helpOpen) {
				helpOpen = false;
				return;
			}
			const t = e.target as HTMLElement | null;
			if (
				t &&
				(t.tagName === 'INPUT' ||
					t.tagName === 'TEXTAREA' ||
					t.tagName === 'SELECT' ||
					t.tagName === 'BUTTON' ||
					t.isContentEditable)
			) {
				return;
			}
			if (e.code === 'Space' && !e.repeat && mode === 'playback' && !videoLoading) {
				e.preventDefault();
				toggleVideoPlay();
			} else if (e.key === 'Escape' && mode === 'carousel') {
				toggleMode();
			}
		}
		window.addEventListener('keydown', onKey);
		return () => window.removeEventListener('keydown', onKey);
	});

	// Help popover (S7) dismissal — registered unconditionally (unlike the
	// playback keydown above, which only exists while a video is loaded):
	// Escape closes it, and a pointerdown anywhere outside .help-wrap
	// closes it. The toggle button lives inside .help-wrap, so its own
	// click is never treated as an outside click.
	$effect(() => {
		function onHelpKey(e: KeyboardEvent) {
			if (e.key === 'Escape' && helpOpen) helpOpen = false;
		}
		function onHelpOutside(e: PointerEvent) {
			if (helpOpen && !(e.target as HTMLElement).closest('.help-wrap')) {
				helpOpen = false;
			}
		}
		window.addEventListener('keydown', onHelpKey);
		document.addEventListener('pointerdown', onHelpOutside);
		return () => {
			window.removeEventListener('keydown', onHelpKey);
			document.removeEventListener('pointerdown', onHelpOutside);
		};
	});

	// `videoLoading` tracks whether the <video> element has finished its first
	// load. It starts `false`; when the `video` prop first appears (or its url
	// changes), the $effect below sets it to `true` so the spinner shows while
	// the element mounts. `oncanplay` (in the template) flips it back to
	// `false` once playback is possible. `onerror` also clears it so a broken
	// codec / dead blob can't leave the spinner spinning forever.
	$effect(() => {
		void video?.url;
		if (video) {
			// A fresh preview → show the spinner until the <video> element's
			// oncanplay fires. Reset the scrubber's time world too — stale
			// seconds from the previous source would render a bogus
			// "0:45 / 0:00" readout until the new metadata lands.
			// (loop/speed are user settings: kept, re-applied on load.)
			videoLoading = true;
			videoTime = 0;
			videoDuration = 0;
		} else {
			resetVideoState();
		}
	});

	function setLayout(mode: string) {
		if (import.meta.env.DEV) console.log('[Frame] Layout:', mode);
		onlayoutChange?.(mode);
	}

	function handlePreviewClick() {
		if (import.meta.env.DEV) console.log('[Frame] Preview image clicked');
	}
</script>

<header class="frame" data-layout={layoutMode}>
	<!-- Top section: the app's own window chrome (decorations off).
	     Layout: [logo] [guaranteed empty drag strip, flex:1] [frame nav +
	     layout switch] [theme · provider · kb-hint] [− □ ×].
	     .frame-top + .topbar-center + .logo carry the bare
	     data-tauri-drag-region marker: Tauri's drag script only fires on a
	     DIRECT click to the marked element, so the empty strip + row padding
	     drag the window at ANY width while every button/select in the row
	     stays fully interactive (Tauri excludes CLICKABLE tags automatically). -->
	<div class="frame-top" data-tauri-drag-region>
		<div class="logo" data-tauri-drag-region>
			<img src="/icons/vm-mark-64.png" alt="VisionMachine" class="logo-icon" width="28" height="28" />
			<span class="logo-text">{APP_CONSTANTS.strings.appName}</span>
			{#if showWelcome}
				<span class="welcome-badge"><ChromeIcon id="sparkle" size={14} /> New</span>
			{/if}
		</div>

		{#if ontogglebins}
			<button class="bins-btn" onclick={ontogglebins} title="Projects and sessions"><ChromeIcon id="proj-folder" size={12} /><span class="bins-label">{binslabel ?? 'Projects'}</span><span class="bins-chev" aria-hidden="true">▾</span></button>
		{/if}

		<!-- Guaranteed empty drag space: always present (min-width), grows
		     with the window; nothing renders inside it. -->
		<div class="topbar-center" data-tauri-drag-region aria-hidden="true"></div>

		<div class="layout-controls">
			{#if totalFrames !== null && fps !== null}
				<!-- Frame stepping (B4): moves the shared selectedFrame by ±8.
					 Lives next to the layout buttons — the top-panel home for
					 frame navigation, in both playback and carousel modes. -->
				<span class="frame-step" role="group" aria-label="Frame stepping">
					<button
						class="layout-btn frame-step-btn"
						onclick={() => stepFrames(-1)}
						disabled={!canStepPrev}
						title={canStepPrev ? APP_CONSTANTS.strings.frameStepPrev : APP_CONSTANTS.strings.frameStepDisabled}
					>
						‹ {CAROUSEL_FRAME_STEP}
					</button>
					<button
						class="layout-btn frame-step-btn"
						onclick={() => stepFrames(1)}
						disabled={!canStepNext}
						title={canStepNext ? APP_CONSTANTS.strings.frameStepNext : APP_CONSTANTS.strings.frameStepDisabled}
					>
						{CAROUSEL_FRAME_STEP} ›
					</button>
				</span>
			{/if}
			{#each layouts as layout}
				<button
					class="layout-btn {layoutMode === layout.id ? 'active' : ''}"
					onclick={() => setLayout(layout.id)}
					title={layout.label}
				>
					<ChromeIcon id={layout.iconId} size={16} /><span class="btn-label">{layout.label}</span>
				</button>
			{/each}
		</div>

		<!-- Status cluster: theme + provider (moved up from the removed
		     .frame-bottom strip — that full row frees space for the panels). -->
		{#snippet kbRows()}
			<span class="kb-group">{APP_CONSTANTS.strings.kbGroupPlayback}</span>
			<span class="kb-row"><b>← / →</b> {APP_CONSTANTS.strings.kbStep}</span>
			<span class="kb-row"><b>, / .</b> {APP_CONSTANTS.strings.kbFrameStep1}</span>
			<span class="kb-row"><b>Space</b> {APP_CONSTANTS.strings.kbPlay}</span>
			<span class="kb-row"><b>J / K / L</b> {APP_CONSTANTS.strings.kbShuttle}</span>
			<span class="kb-row"><b>Home / End</b> {APP_CONSTANTS.strings.kbHomeEnd}</span>
			<span class="kb-row"><b>Esc</b> {APP_CONSTANTS.strings.kbEsc}</span>
			<span class="kb-group">{APP_CONSTANTS.strings.kbGroupEditing}</span>
			<span class="kb-row"><b>Ctrl+Z</b> {APP_CONSTANTS.strings.kbUndo}</span>
			<span class="kb-row"><b>Ctrl+Shift+Z</b> {APP_CONSTANTS.strings.kbRedo}</span>
			<span class="kb-row"><b>Ctrl+S</b> {APP_CONSTANTS.strings.kbSave}</span>
			<span class="kb-row"><b>Ctrl+N</b> {APP_CONSTANTS.strings.kbNewSession}</span>
			<span class="kb-row"><b>Ctrl+D</b> {APP_CONSTANTS.strings.kbDuplicate}</span>
			<span class="kb-row"><b>Delete</b> {APP_CONSTANTS.strings.kbDeletePipe}</span>
			<span class="kb-row"><b>Ctrl+Enter</b> {APP_CONSTANTS.strings.kbGenerate}</span>
		{/snippet}
		<div class="topbar-status">
			<div class="theme-selector">
				<label for="theme-select">Theme:</label>
				<select id="theme-select" value={selectedTheme} onchange={(e) => onthemeChange?.(e.currentTarget.value)}>
					{#each APP_CONSTANTS.themes as theme}
						<option value={theme.id}>{theme.name}</option>
					{/each}
				</select>
			</div>

			{#if saveState}<span class="save-chip" data-state={saveState} role="status" aria-label={`Save state: ${saveState}`}><span class="save-dot" aria-hidden="true"></span>{saveState === 'saved' ? 'Saved' : saveState === 'saving' ? 'Saving…' : 'Unsaved'}</span>{/if}

			{#if providers && providerStatus && onopenprovidersettings}
				<ProviderStatus {providers} providerStatus={providerStatus} loading={providerLoading} onopen={onopenprovidersettings} />
			{/if}

			<!-- 2e: keyboard layer discoverability — a quiet hint affordance
			     that lists the top-panel shortcuts on hover/focus. CSS-only
			     popover; a real <button> so it is focusable + labelled. -->
			<button type="button" class="kb-hint" aria-label={APP_CONSTANTS.strings.kbShortcutsHint}>
				<ChromeIcon id="keyboard" size={14} />
				<span class="kb-pop" role="tooltip">
					{@render kbRows()}
				</span>
			</button>

			<!-- S7: help popover — guide / releases / issues links (via the
			     allowlisted Tauri open_url command, window.open fallback)
			     plus the keyboard layer and the app version. Dismissed by
			     Escape, outside pointerdown, or choosing a link. -->
			<span class="help-wrap">
				<button type="button" class="help-btn" aria-label="Help" aria-haspopup="menu" aria-expanded={helpOpen} onclick={() => (helpOpen = !helpOpen)}><ChromeIcon id="info" size={14} /></button>
				{#if helpOpen}
					<div class="help-pop">
						<button type="button" class="help-row" onclick={() => openHelpLink(HELP_GUIDE_URL)}>User guide</button>
						<button type="button" class="help-row" onclick={() => openHelpLink(HELP_RELEASES_URL)}>What's new (releases)</button>
						<button type="button" class="help-row" onclick={() => openHelpLink(HELP_ISSUES_URL)}>Report an issue</button>
						<div class="help-divider" role="separator"></div>
						<div class="help-kb">
							{@render kbRows()}
						</div>
						<div class="help-divider" role="separator"></div>
						<div class="help-about">VisionMachine {APP_CONSTANTS.strings.version}</div>
					</div>
				{/if}
			</span>
		</div>

		<WindowControls />
	</div>

	<!-- Middle section: frame/video preview container -->
	<div class="frame-preview" style={`height:${stripH}px`}>
		{#if video}
			{#if mode === 'carousel' && carouselReady}
				<!-- Carousel mode: the SAME <video> element is parked in the
					 center card (bound by FrameCarousel), with decoded neighbor
					 cards around it. No source reload on the mode toggle. -->
				<FrameCarousel
					video={video}
					bind:videoEl
					totalFrames={totalFrames!}
					fps={fps!}
					frame={carouselFrame}
					videoAspect={videoAspect}
					stripH={stripH}
					sideStops={sideStops}
					onchipclick={onchipclick}
					onframeSelect={(f: number) => oncarouselSelect?.(f)}
					onexit={toggleMode}
				/>
				<!-- Play outside + the 2f restore pill float over the carousel:
					 the carousel owns the strip's own nav/exit buttons, so these
					 sit in the strip's bottom-right / top-right corners. -->
				{#if onplayoutside}
					<button
						class="outside-float"
						onclick={handlePlayOutside}
						title={APP_CONSTANTS.strings.playOutsideHint}
						aria-label={APP_CONSTANTS.strings.playOutside}
					>
						<ChromeIcon id="external" size={16} />
					</button>
				{/if}
				<!-- Transport cluster for carousel mode (rev2): the same
				     loop/speed/play controls as playback mode, bottom-left,
				     so entering the carousel never loses the old buttons.
				     Play reads the element's own paused state. -->
				<div class="carousel-ctl" role="group" aria-label={APP_CONSTANTS.strings.playbackControls}>
					<span class="ctl-time" aria-hidden="true">{carouselFrame ?? 0} / {totalFrames}</span>
					<span class="ctl-cluster">
						<button class="ctl-btn" class:active={loopEnabled} onclick={toggleLoop} title={APP_CONSTANTS.strings.loopHint} aria-label={APP_CONSTANTS.strings.loopHint} aria-pressed={loopEnabled}>
							<ChromeIcon id="loop" size={14} />
						</button>
						<select class="ctl-speed" value={String(playbackRate)} onchange={(e) => applySpeed(e.currentTarget.value)} title={APP_CONSTANTS.strings.speedLabel} aria-label={APP_CONSTANTS.strings.speedLabel}>
							{#each SPEED_OPTIONS as s}
								<option value={String(s)}>{s}×</option>
							{/each}
						</select>
						<button class="ctl-btn ctl-play" onclick={toggleCarouselPlay} title={videoPlaying ? 'Pause' : 'Play'} aria-label={videoPlaying ? 'Pause video' : 'Play video'}>
							{#if videoPlaying}
								<ChromeIcon id="pause" size={14} />
							{:else}
								<ChromeIcon id="play" size={14} />
							{/if}
						</button>
					</span>
				</div>
			{:else}
			<div class="frame-video-wrap">
				<!-- Spinner overlay while the <video> element is still probing.
				     The element itself always mounts when video is present so
				     its canplay handler can fire; the overlay just visually
				     hides the 0:00 shell until that happens. -->
				{#if videoLoading}
					<div class="frame-video-loading" aria-hidden="true">
						<span class="frame-video-loading-label">loading…</span>
					</div>
				{/if}
				<video
					bind:this={videoEl}
					class="frame-video"
					data-vm-display
					src={video.url}
					muted
					playsinline
					loop={loopEnabled}
					oncanplay={() => (videoLoading = false)}
					onerror={() => (videoLoading = false)}
					onpause={() => (videoPlaying = false)}
					onplay={() => (videoPlaying = true)}
					onended={() => (videoPlaying = false)}
						ontimeupdate={handleTimeUpdate}
					onloadedmetadata={() => {
						videoDuration = videoEl?.duration ?? 0;
						// Re-apply the user's chosen speed to the fresh element —
						// a new source resets playbackRate to 1 natively.
						if (videoEl) videoEl.playbackRate = playbackRate;
					}}
				></video>
				<span class="frame-video-label">
					<!-- 2d: badge distinguishes the composed full-session video
					     from a single pipe clip in the same preview slot. -->
					{#if isSessionVideo}
						<span class="session-badge" title="{APP_CONSTANTS.strings.sessionVideoBadgeHint}">SESSION</span>
					{/if}
					{video.label}
				</span>
				{#if totalFrames !== null}
					<!-- Frame position readout (playback mode): the top panel's
						 frame-step buttons need a visible position to act on. -->
					<span class="frame-position">{carouselFrame ?? 0} / {totalFrames}</span>
				{/if}
				<!-- 2a/2b cluster, professional composition: a time chip floats
					 bottom-LEFT, one compact control pill bottom-RIGHT, and the
					 scrubber is a 3px hairline tied to the panel's very bottom
					 edge. No background bar — the chips sit directly on the
					 media with a faint glass tint. The discrete frame world
					 (‹8/8›, frame ruler, arrow keys) stays exactly as it was. -->
				<div class="frame-controls" role="group" aria-label={APP_CONSTANTS.strings.playbackControls}>
					<span class="ctl-time" aria-hidden="true">{formatTime(videoTime)} / {formatTime(videoDuration)}</span>
					<span class="ctl-cluster">
						<button class="ctl-btn" class:active={loopEnabled} onclick={toggleLoop}
							title={APP_CONSTANTS.strings.loopHint} aria-label={APP_CONSTANTS.strings.loopHint} aria-pressed={loopEnabled}>
							<ChromeIcon id="loop" size={14} />
						</button>
						<select class="ctl-speed" value={String(playbackRate)}
							onchange={(e) => applySpeed(e.currentTarget.value)}
							title={APP_CONSTANTS.strings.speedLabel} aria-label={APP_CONSTANTS.strings.speedLabel}>
							{#each SPEED_OPTIONS as s}
								<option value={String(s)}>{s}×</option>
							{/each}
						</select>
						{#if onplayoutside}
							<button class="ctl-btn" onclick={handlePlayOutside}
								title={APP_CONSTANTS.strings.playOutsideHint} aria-label={APP_CONSTANTS.strings.playOutside}>
								<ChromeIcon id="external" size={14} />
							</button>
						{/if}
						{#if carouselReady}
							<!-- Playback ⇄ carousel toggle (plan B3): moved into the
								 control cluster, still gated on known fps + frame
								 bounds. -->
							<button
								class="ctl-btn {mode === 'carousel' ? 'active' : ''}"
								onclick={toggleMode}
								title={mode === 'carousel' ? APP_CONSTANTS.strings.frameCarouselToPlayback : APP_CONSTANTS.strings.frameCarouselHint}
								aria-label={APP_CONSTANTS.strings.frameCarousel}
							>
								<ChromeIcon id="menu" size={14} />
							</button>
						{/if}
						<button
							class="ctl-btn ctl-play"
							onclick={toggleVideoPlay}
							title={videoPlaying ? 'Pause' : 'Play'}
							aria-label={videoPlaying ? 'Pause video' : 'Play video'}
						>
							{#if videoPlaying}
								<ChromeIcon id="pause" size={14} />
							{:else}
								<ChromeIcon id="play" size={14} />
							{/if}
						</button>
					</span>
				</div>
				<!-- 2b scrubber: a full-width 3px hairline tied to the panel's
					 bottom edge. The <input> is an invisible 14px hit strip
					 (keyboard-operable, native thumb/track hidden); the visible
					 line + hover dot are decorative layers driven by
					 --scrub-pct. Idle state is a quiet hairline; the accent
					 dot only materialises on hover/focus. -->
				<input
					class="ctl-scrub"
					type="range"
					min="0"
					max={videoDuration || 0}
					step="0.01"
					value={videoTime}
					oninput={handleScrub}
					aria-label={APP_CONSTANTS.strings.scrubLabel}
					style:--scrub-pct={scrubPct}
					disabled={videoDuration === 0}
				/>
				{#if videoDuration > 0}
					<span class="ctl-scrub-line" style:--scrub-pct={scrubPct} aria-hidden="true"></span>
					<span class="ctl-scrub-dot" style:--scrub-pct={scrubPct} aria-hidden="true"></span>
				{/if}
			</div>
			{/if}
		{:else if previewImage}
			<div class="preview-img-wrap" role="button" tabindex="0" aria-label="Toggle playback mode" onkeydown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); handlePreviewClick(); } }} onclick={handlePreviewClick}>
				<img src={previewImage} alt="Frame preview" class="preview-img" />
			</div>
		{:else}
			<div class="preview-empty" role="button" tabindex="0" aria-label="Toggle playback mode" onkeydown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); handlePreviewClick(); } }} onclick={handlePreviewClick}>
				<span class="preview-icon"><ChromeIcon id="play" size={18} /></span>
				<span class="preview-label">Frame &lt;img-video-container&gt;</span>
			</div>
		{/if}

		<!-- Tiny global frame ruler: overlaid at the bottom of the preview,
			 disabled by default (showRuler). Purely decorative — no events. -->
		{#if showRuler && ruler}
			<div class="global-ruler" aria-hidden="true">
				{#each ruler.ticks as tick}
					<div
						class="g-tick"
						class:g-major={tick % 32 === 0}
						style={`left: ${(tick / Math.max(1, ruler.total - 1)) * 100}%`}
					>
						{#if tick % 32 === 0}<span class="g-label">{tick}</span>{/if}
					</div>
				{/each}
				<div
					class="g-playhead"
					style={`left: ${(ruler.frame / Math.max(1, ruler.total - 1)) * 100}%`}
				></div>
			</div>
		{/if}
	</div>

	<!-- The theme selector, provider chip and keyboard-hint now live in
	     .frame-top (top-right cluster). The profile row (avatar + name +
	     Settings + Logout) lives in the compact ProfilePanel at the bottom
	     of the left column, so it is reachable in EVERY layout mode. -->
</header>

<style>
	.frame {
		display: flex;
		flex-direction: column;
		background: var(--bg-secondary);
		border-bottom: 1px solid var(--border);
		flex-shrink: 0;
		user-select: none;
	}

	/* ── Top section (the app's own window chrome; decorations are off) ──
	   Single saturated row: [logo] [guaranteed empty drag strip] [frame nav +
	   layout switch] [theme · provider · kb-hint] [− □ ×]. The bare
	   data-tauri-drag-region markers fire only on DIRECT clicks to the marked
	   element, so the empty strip + row padding drag at any width while every
	   button/select stays interactive. */
	.frame-top {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 6px 10px;
		min-height: 44px;
		border-bottom: 1px solid var(--border);
	}

	/* Guaranteed empty drag space: always present (min-width), stretches with
	   the window; never carries content. */
	.topbar-center {
		flex: 1 1 40px;
		min-width: 40px;
		height: 100%;
	}

	/* Status cluster (theme · provider · kb-hint): hugs the window controls,
	   shrinks before the window ever has to. */
	.topbar-status {
		display: flex;
		align-items: center;
		gap: 10px;
		min-width: 0;
		/* Visible (was hidden): the kb-hint and help popovers position
		   absolutely below this row and would be clipped to its 26px box. */
		overflow: visible;
	}
	.topbar-status :global(.provider-chip) {
		min-width: 0;
		max-width: 190px;
	}
	.topbar-status :global(.chip-label) {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	/* Save-state chip (S4): quiet sibling of the provider chip — same
	   26px height, dot carries the state (gold only when unsaved). */
	.save-chip {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		height: 26px;
		padding: 0 10px;
		border: 1px solid var(--border);
		border-radius: 6px;
		background: var(--bg-tertiary);
		color: var(--text-secondary);
		font-size: 0.72rem;
		letter-spacing: 0.04em;
		text-transform: uppercase;
		white-space: nowrap;
	}
	.save-dot {
		width: 7px;
		height: 7px;
		border-radius: 50%;
		background: var(--text-muted, #6b6b80);
		flex: none;
	}
	.save-chip[data-state='unsynced'] {
		color: var(--text-primary);
	}
	.save-chip[data-state='unsynced'] .save-dot {
		background: var(--gold, #d9a05b);
	}
	.save-chip[data-state='saving'] .save-dot {
		background: var(--text-secondary);
	}

	.logo {
		display: flex;
		align-items: center;
		gap: 10px;
		font-size: 1rem;
		font-weight: 700;
		color: var(--text-primary);
		letter-spacing: -0.02em;
		flex-shrink: 0;
	}

	  .logo-icon {
		width: 28px;
		height: 28px;
		object-fit: contain;
		display: block;
		flex-shrink: 0;
	}

	.welcome-badge {
		/* Template A: the "New" marker is a real feature indicator, but a
		   solid accent chip, not a hardcoded decorative gradient. */
		background: var(--accent);
		color: var(--text-inverse, #0a0a0f);
		font-size: 0.65rem;
		padding: 2px 8px;
		border-radius: 3px;
		font-weight: 700;
		display: inline-flex;
		align-items: center;
		gap: 4px;
	}

	.layout-controls {
		display: flex;
		gap: 6px;
	}

	.layout-btn {
		position: relative;
		padding: 6px 12px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 6px;
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5), -2px 3px 0 rgba(0, 0, 0, 0.42);
		color: var(--text-secondary);
		cursor: pointer;
		font-size: 0.8rem;
		transition: background-color 140ms ease-out, color 140ms ease-out, border-color 140ms ease-out, box-shadow 160ms ease-out, transform 160ms ease-out;
		display: flex;
		align-items: center;
		gap: 5px;
		font-family: inherit;
	}

	.layout-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
		border-color: var(--border-light);
	}

	/* H3 bevel swap + G2 ticks (ui-fundamentals §1) — was solid accent.
	   Topbar cluster sits right of scene center: extrusion falls left,
	   the face sinks down-left into the base. */
	.layout-btn.active {
		background: #171724;
		color: var(--text-primary);
		border-color: var(--border);
		transform: translate(-1px, 1px);
		box-shadow: inset -1px -1px 0 rgba(255, 255, 255, 0.14), inset 1px 1px 0 rgba(0, 0, 0, 0.6);
	}
	.layout-btn:active {
		transform: translate(-1px, 1px);
	}
	.layout-btn.active::after {
		content: '';
		position: absolute;
		bottom: 2px;
		left: 8px;
		right: 8px;
		height: 3px;
		background: repeating-linear-gradient(90deg, #e8e8f0 0 3px, transparent 3px 6px);
		pointer-events: none;
	}

	/* ── Preview section ── */
	.frame-preview {
		display: flex;
		align-items: center;
		justify-content: center;
		height: 180px;
		background: var(--bg-primary);
		border-bottom: 1px solid var(--border);
		cursor: pointer;
		position: relative;
		overflow: hidden;
		/* LMB hold+move on the preview = frame sweep (carousel), not a native
			grab/drag of the panel content. */
		user-select: none;
		-webkit-user-drag: none;
		touch-action: pan-x;
	}

	.frame-preview::before {
		content: '';
		position: absolute;
		inset: 0;
		background: radial-gradient(ellipse at center, var(--accent-glow) 0%, transparent 70%);
		opacity: 0.12;
		pointer-events: none;
	}

	.frame-video-wrap {
		position: absolute;
		inset: 0;
		display: flex;
		align-items: center;
		justify-content: center;
		z-index: 1;
	}

	.frame-video {
		width: 100%;
		height: 100%;
		object-fit: contain;
		background: #000;
		position: relative;
		z-index: 0;
		/* Swallow the native media grab: an LMB drag that starts on the video
			either sweeps frames (carousel) or is inert, never drags the panel. */
		-webkit-user-drag: none;
		user-select: none;
	}

	/* Shown while the blob is still loading — a 0:00 <video> shell is dead
	   anyway, so a spinner reads as "loading" instead of "broken".
	   It overlays the <video> (which is always mounted so its canplay
	   can fire) until the element is ready. */
	.frame-video-loading {
		position: absolute;
		inset: 0;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 10px;
		background: #000;
	}
	.frame-video-loading::after {
		content: '';
		width: 26px;
		height: 26px;
		border-radius: 50%;
		border: 2px solid var(--border);
		border-top-color: var(--accent-color, #ff3e00);
		animation: frame-video-spin 0.8s linear infinite;
	}
	.frame-video-loading-label {
		font-size: 0.7rem;
		color: var(--text-muted, #71717a);
		font-family: 'JetBrains Mono', monospace;
	}
	@keyframes frame-video-spin {
		to { transform: rotate(360deg); }
	}

	/* ── Playback control cluster (2a/2b) — quiet, professional composition ── */
	/* A small time chip bottom-LEFT, one compact control pill bottom-RIGHT,
	   and a 3px hairline scrubber pinned to the panel's very bottom edge.
	   No background bar, no gradient: the chips float over the media with
	   a faint glass tint; the scrubber shows only a quiet line at idle —
	   the thumb materialises on hover. */
	.frame-controls {
		position: absolute;
		left: 0;
		right: 0;
		bottom: 10px; /* just above the 10px scrubber hit strip */
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		padding: 0 10px;
		z-index: 6;
		/* The row itself never blocks: media click/drag passes through the
		   gap between the two chips; only the chips take input. */
		pointer-events: none;
	}
	.frame-controls > * {
		pointer-events: auto;
	}

	.ctl-time {
		font-family: 'JetBrains Mono', monospace;
		font-size: 0.62rem;
		color: rgba(255, 255, 255, 0.78);
		background: rgba(0, 0, 0, 0.35);
		border-radius: 4px;
		padding: 2px 7px;
		white-space: nowrap;
		backdrop-filter: blur(4px);
	}

	.ctl-cluster {
		display: flex;
		align-items: center;
		gap: 2px;
		padding: 2px 4px;
		background: rgba(0, 0, 0, 0.35);
		border-radius: 8px;
		backdrop-filter: blur(4px);
	}

	/* 2b scrubber: a 10px hit strip pinned to the panel's bottom edge.
	   It is a pure overlay on the video (transparent element background,
	   z-index above the <video>) — the whiteness you saw was the TRACK
	   COLOR itself: a 30%-white line over the black letterbox reads as a
	   plain white strip no matter how "low" the opacity. So:
	   IDLE   — 4px line, accent fill up to --scrub-pct, then a
	            SEMI-TRANSPARENT DARK track (black 45%): invisible-ish on
	            the letterbox, a quiet dark glass line over picture.
	   HOVER  — YouTube behaviour: the bar brightens (track → 35% white),
	            grows 4px → 6px, and the soft thumb appears. */
	.ctl-scrub {
		position: absolute;
		left: 0;
		right: 0;
		bottom: 0;
		width: 100%;
		height: 10px;
		margin: 0;
		padding: 0;
		z-index: 7;
		-webkit-appearance: none;
		appearance: none;
		border: none;
		border-radius: 2px;
		background-color: transparent;
		cursor: pointer;
		background-image: linear-gradient(to right,
			var(--accent-color, #59b5ff) 0%,
			var(--accent-color, #59b5ff) var(--scrub-pct, 0%),
			rgba(0, 0, 0, 0.45) var(--scrub-pct, 0%),
			rgba(0, 0, 0, 0.45) 100%);
		background-repeat: no-repeat;
		background-size: 100% 4px;
		background-position: left bottom;
	}
	/* YouTube: on hover the bar brightens to a translucent white and grows
	   (4px → 6px); the soft thumb also fades in (rules below). */
	.ctl-scrub:hover {
		background-size: 100% 6px;
		background-image: linear-gradient(to right,
			var(--accent-color, #59b5ff) 0%,
			var(--accent-color, #59b5ff) var(--scrub-pct, 0%),
			rgba(255, 255, 255, 0.35) var(--scrub-pct, 0%),
			rgba(255, 255, 255, 0.35) 100%);
	}
	.ctl-scrub:disabled {
		background-image: none;
		cursor: default;
	}
	.ctl-scrub:focus {
		outline: none;
	}
	.ctl-scrub::-webkit-slider-runnable-track {
		height: 10px;
		background: transparent;
		border: none;
	}
	.ctl-scrub::-webkit-slider-thumb {
		-webkit-appearance: none;
		appearance: none;
		width: 10px;
		height: 10px;
		border-radius: 50%;
		/* YouTube-style soft handle: a semi-transparent white radial
		   gradient that fades to transparent at the edge — no hard
		   border, no gray disc. */
		background: radial-gradient(circle at 50% 50%,
			rgba(255, 255, 255, 0.9) 0%,
			rgba(255, 255, 255, 0.45) 45%,
			rgba(255, 255, 255, 0) 72%);
		border: none;
		box-shadow: 0 0 4px rgba(0, 0, 0, 0.4);
		opacity: 0;
		transition: opacity 120ms ease;
		cursor: pointer;
	}
	.ctl-scrub:hover::-webkit-slider-thumb,
	.ctl-scrub:active::-webkit-slider-thumb,
	.ctl-scrub:focus-visible::-webkit-slider-thumb {
		opacity: 1;
	}
	.ctl-scrub::-moz-range-track {
		height: 10px;
		background: transparent;
		border: none;
	}
	.ctl-scrub::-moz-range-thumb {
		width: 10px;
		height: 10px;
		border-radius: 50%;
		background: radial-gradient(circle at 50% 50%,
			rgba(255, 255, 255, 0.9) 0%,
			rgba(255, 255, 255, 0.45) 45%,
			rgba(255, 255, 255, 0) 72%);
		border: none;
		box-shadow: 0 0 4px rgba(0, 0, 0, 0.4);
		opacity: 0;
		transition: opacity 120ms ease;
		cursor: pointer;
	}
	.ctl-scrub:hover::-moz-range-thumb,
	.ctl-scrub:active::-moz-range-thumb,
	.ctl-scrub:focus-visible::-moz-range-thumb {
		opacity: 1;
	}

	.ctl-btn {
		position: relative;
		width: 22px;
		height: 22px;
		border-radius: 5px;
		border: 1px solid var(--border);
		background: var(--bg-tertiary);
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5);
		color: rgba(255, 255, 255, 0.7);
		cursor: pointer;
		display: flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		transition: background-color 120ms ease-out, color 120ms ease-out, transform 120ms ease-out, box-shadow 160ms ease-out;
	}
	.ctl-btn:hover {
		background: var(--bg-hover);
		color: #fff;
	}
	/* Hydraulic side follows the cluster anchor vs scene center (canon §4):
	   playback cluster floats bottom-right → extrusion falls left and the
	   face sinks down-left; the carousel cluster (bottom-left, scoped
	   below) mirrors it. */
	.frame-controls .ctl-btn {
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5), -2px 3px 0 rgba(0, 0, 0, 0.42);
	}
	.frame-controls .ctl-btn:active,
	.frame-controls .ctl-btn.active {
		transform: translate(-1px, 1px);
	}
	/* H3 bevel swap + G2 ticks (ui-fundamentals §1) — was accent color only. */
	.ctl-btn.active {
		background: #171724;
		color: var(--text-primary);
		box-shadow: inset -1px -1px 0 rgba(255, 255, 255, 0.14), inset 1px 1px 0 rgba(0, 0, 0, 0.6);
	}
	.ctl-btn.active::after {
		content: '';
		position: absolute;
		bottom: 2px;
		left: 4px;
		right: 4px;
		height: 3px;
		background: repeating-linear-gradient(90deg, #e8e8f0 0 3px, transparent 3px 6px);
		pointer-events: none;
	}
	.ctl-play {
		font-size: 0.66rem;
	}

	.ctl-speed {
		height: 22px;
		padding: 0 3px;
		background: var(--bg-tertiary);
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5), -2px 3px 0 rgba(0, 0, 0, 0.42);
		color: rgba(255, 255, 255, 0.7);
		border: 1px solid var(--border);
		border-radius: 5px;
		font-size: 0.62rem;
		font-family: 'JetBrains Mono', monospace;
		cursor: pointer;
		flex-shrink: 0;
	}
	.ctl-speed:hover {
		background: rgba(255, 255, 255, 0.1);
		color: #fff;
	}
	.ctl-speed:focus {
		outline: none;
	}
	.ctl-speed option {
		background: var(--bg-tertiary);
		color: var(--text-primary);
	}

	/* 2d — "SESSION" badge on the preview label: the composed full-session
	   video is visually distinguished from a single-pipe clip in the slot. */
	.session-badge {
		display: inline-block;
		font-size: 0.55rem;
		font-weight: 700;
		letter-spacing: 0.06em;
		color: var(--accent-color, #59b5ff);
		background: var(--bg-tertiary);
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5);
		padding: 1px 5px;
		border-radius: 3px;
		margin-right: 6px;
		vertical-align: middle;
	}

	/* Play-outside float for carousel mode (in playback mode the button lives
	   in the control bar). Bottom-right of the strip; the carousel's own
	   nav/exit buttons use the vertical-center sides and top-right, so there
	   is no collision. */
	.outside-float {
		position: absolute;
		bottom: 8px;
		right: 8px;
		z-index: 22;
		width: 30px;
		height: 30px;
		border-radius: 50%;
		border: 1px solid var(--border);
		background: var(--bg-tertiary);
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5), -2px 3px 0 rgba(0, 0, 0, 0.42);
		color: var(--text-primary);
		cursor: pointer;
		display: flex;
		align-items: center;
		justify-content: center;
		transition: box-shadow 160ms ease-out, transform 160ms ease-out, background-color 140ms ease-out;
	}
	.outside-float:hover {
		background: var(--bg-hover);
	}
	/* Bottom-right floater: right of scene center → sink down-left. */
	.outside-float:active {
		transform: translate(-1px, 1px);
	}

	/* Transport cluster float for carousel mode (rev2): same ctl-cluster
	   styling as playback mode, anchored bottom-left of the strip. */
	.carousel-ctl {
		position: absolute;
		left: 8px;
		bottom: 8px;
		z-index: 22;
		display: flex;
		align-items: center;
		gap: 8px;
	}
	/* Unified strip-button language (rev2): same 26px boxed controls as
	   the carousel's immersive/exit/nav — no pill cluster inside the strip. */
	.carousel-ctl .ctl-cluster {
		background: transparent;
		border: 0;
		padding: 0;
		gap: 4px;
		backdrop-filter: none;
	}
	.carousel-ctl .ctl-btn {
		position: relative;
		width: 26px;
		height: 26px;
		border-radius: 6px;
		border: 1px solid var(--border);
		background: var(--bg-tertiary);
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5), 2px 3px 0 rgba(0, 0, 0, 0.42);
		color: var(--text-secondary);
	}
	.carousel-ctl .ctl-btn:hover { background: var(--bg-hover); color: var(--text-primary); }
	.carousel-ctl .ctl-btn:active { transform: translate(1px, 1px); }
	/* H3 bevel swap + G2 ticks for toggles in the strip (loop). */
	.carousel-ctl .ctl-btn.active {
		background: #171724;
		color: var(--text-primary);
		transform: translate(1px, 1px);
		box-shadow: inset -1px -1px 0 rgba(255, 255, 255, 0.14), inset 1px 1px 0 rgba(0, 0, 0, 0.6);
	}
	.carousel-ctl .ctl-btn.active::after {
		content: '';
		position: absolute;
		bottom: 2px;
		left: 5px;
		right: 5px;
		height: 3px;
		background: repeating-linear-gradient(90deg, #e8e8f0 0 3px, transparent 3px 6px);
		pointer-events: none;
	}
	.carousel-ctl .ctl-speed { height: 26px; border-radius: 6px; box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5), 2px 3px 0 rgba(0, 0, 0, 0.42); }
	.carousel-ctl .ctl-time { border-radius: 4px; }

	/* 2e — keyboard-shortcut hint: a quiet affordance in the saturated top
	   row (top-right cluster); hover/focus reveals a CSS-only popover.
	   It opens DOWNWARD — the row is now the top edge of the window, so an
	   upward popover would clip off-screen. */
	.kb-hint {
		position: relative;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 26px;
		height: 26px;
		border-radius: 5px;
		border: 1px solid var(--border);
		background: transparent;
		color: var(--text-muted);
		font-size: 0.8rem;
		cursor: help;
		outline: none;
		padding: 0;
	}
	.kb-hint:hover,
	.kb-hint:focus {
		color: var(--text-primary);
		border-color: var(--border-light, var(--border));
	}
	.kb-pop {
		visibility: hidden;
		opacity: 0;
		position: absolute;
		top: calc(100% + 8px);
		right: 0;
		display: flex;
		flex-direction: column;
		gap: 4px;
		padding: 8px 10px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 8px;
		box-shadow: 0 6px 24px rgba(0, 0, 0, 0.4);
		white-space: nowrap;
		max-height: min(72vh, 520px);
		overflow-y: auto;
		transition: opacity 120ms ease;
		pointer-events: none;
		z-index: 50;
	}
	.kb-hint:hover .kb-pop,
	.kb-hint:focus .kb-pop {
		visibility: visible;
		opacity: 1;
	}
	.kb-group {
		font-size: 10px;
		text-transform: uppercase;
		letter-spacing: 0.08em;
		color: var(--text-muted);
		margin-top: 6px;
	}
	.kb-group:first-child {
		margin-top: 0;
	}
	.kb-row {
		font-size: 0.68rem;
		color: var(--text-secondary);
		font-family: 'JetBrains Mono', monospace;
	}
	.kb-row b {
		color: var(--text-primary);
		font-weight: 700;
		margin-right: 6px;
	}

	/* S7 — help popover: mirrors the kb-hint icon button anatomy so the
	   two topbar icon buttons match; the panel opens downward (top edge
	   of the window) like .kb-pop. */
	.help-wrap {
		position: relative;
		display: inline-flex;
		flex: none;
	}
	.help-btn {
		position: relative;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 26px;
		height: 26px;
		border-radius: 5px;
		border: 1px solid var(--border);
		background: transparent;
		color: var(--text-muted);
		font-size: 0.8rem;
		cursor: pointer;
		outline: none;
		padding: 0;
	}
	.help-btn:hover,
	.help-btn:focus {
		color: var(--text-primary);
		border-color: var(--border-light, var(--border));
	}
	.help-pop {
		position: absolute;
		top: calc(100% + 8px);
		right: 0;
		width: 248px;
		max-height: min(72vh, 560px);
		overflow-y: auto;
		padding: 6px;
		background: var(--bg-elevated, var(--bg-secondary));
		border: 1px solid var(--border);
		border-radius: 8px;
		box-shadow: 0 12px 32px rgba(0, 0, 0, 0.45);
		z-index: 30;
		display: flex;
		flex-direction: column;
	}
	.help-row {
		font: inherit;
		text-align: left;
		font-size: 12.5px;
		padding: 7px 10px;
		border: none;
		border-radius: 5px;
		background: transparent;
		color: var(--text-primary);
		cursor: pointer;
	}
	.help-row:hover {
		background: var(--bg-hover);
	}
	.help-divider {
		height: 1px;
		background: var(--border);
		margin: 5px 4px;
	}
	.help-kb {
		display: flex;
		flex-direction: column;
		gap: 3px;
		padding: 4px 10px;
	}
	.help-kb .kb-row {
		font-size: 11px;
		color: var(--text-secondary);
		font-family: 'JetBrains Mono', monospace;
	}
	.help-kb .kb-row b {
		color: var(--text-primary);
		font-weight: 700;
		margin-right: 6px;
	}
	.help-about {
		padding: 4px 10px 6px;
		font-size: 11px;
		color: var(--text-muted);
	}

	/* Frame position readout (playback mode): top-right of the preview strip,
		 paired with the top-panel ‹8/8› step buttons. */
	.frame-position {
		position: absolute;
		top: 6px;
		right: 8px;
		font-size: 0.65rem;
		font-family: 'JetBrains Mono', monospace;
		color: var(--text-secondary);
		background: rgba(0, 0, 0, 0.55);
		padding: 2px 6px;
		border-radius: 4px;
		z-index: 2;
	}

	/* Frame-step buttons: compact layout-btn variants (‹8 / 8›) that move the
		 shared selectedFrame by 8. Grouped left of the layout buttons so the
		 top panel's right side reads "frame controls, then layout controls". */
	.frame-step {
		display: flex;
		gap: 6px;
		margin-right: 10px;
	}

	.frame-step-btn {
		padding: 6px 9px;
		font-family: 'JetBrains Mono', monospace;
		font-size: 0.72rem;
	}

	.frame-step-btn:disabled {
		opacity: 0.35;
		cursor: default;
		pointer-events: none;
	}

	.frame-video-label {
		position: absolute;
		top: 6px;
		left: 8px;
		font-size: 0.65rem;
		font-family: 'JetBrains Mono', monospace;
		color: var(--text-secondary);
		background: rgba(0, 0, 0, 0.55);
		padding: 2px 6px;
		border-radius: 4px;
	}

	.preview-empty {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 12px;
		color: var(--text-muted);
		/* Logo stipple boundary motif: quiet dither field behind the
		   empty state (never a glow). */
		background-image: radial-gradient(rgba(255, 255, 255, 0.05) 1px, transparent 1.4px);
		background-size: 5px 5px;
		transition: all var(--transition-fast);
		z-index: 1;
	}

	.preview-empty:hover {
		color: var(--text-secondary);
	}

	.preview-icon {
		font-size: 2rem;
		opacity: 0.4;
	}

	.preview-label {
		font-size: 0.8rem;
		font-style: italic;
		color: var(--text-muted);
		font-family: 'JetBrains Mono', monospace;
	}

	.preview-img-wrap {
		width: 100%;
		height: 100%;
	}
	.preview-img {
		width: 100%;
		height: 100%;
		object-fit: cover;
	}

	/* ── Tiny global frame ruler (overlay strip at the preview bottom) ── */
	.global-ruler {
		position: absolute;
		left: 0;
		right: 0;
		bottom: 0;
		height: 14px;
		z-index: 3;
		pointer-events: none;
		background: var(--bg-primary);
		opacity: 0.55;
	}

	.g-tick {
		position: absolute;
		bottom: 0;
		width: 1px;
		height: 4px;
		background: var(--text-secondary);
		transform: translateX(-50%);
	}

	.g-tick.g-major {
		height: 7px;
	}

	.g-label {
		position: absolute;
		bottom: 8px;
		left: 50%;
		transform: translateX(-50%);
		font-size: 8px;
		line-height: 1;
		font-family: 'JetBrains Mono', monospace;
		color: var(--text-secondary);
		white-space: nowrap;
	}

	.g-playhead {
		position: absolute;
		top: 0;
		bottom: 0;
		width: 2px;
		background: var(--accent-color);
		transform: translateX(-50%);
	}

	/* ── Bottom section removed ──
	   The theme selector, provider chip and keyboard hint now live in
	   .frame-top (top-right cluster), so the full row is freed for the
	   panels below the preview strip. The profile row (avatar + name +
	   Settings + Logout) lives in the compact ProfilePanel at the bottom
	   of the left column, reachable in EVERY layout mode. */

	.theme-selector {
		display: flex;
		align-items: center;
		gap: 8px;
		font-size: 0.8rem;
		color: var(--text-secondary);
	}

	.theme-selector label {
		font-size: 0.75rem;
		color: var(--text-muted);
		font-weight: 500;
	}

	.theme-selector select {
		padding: 5px 10px;
		background: var(--bg-tertiary);
		color: var(--text-primary);
		border: 1px solid var(--border);
		border-radius: 5px;
		cursor: pointer;
		font-size: 0.8rem;
		font-family: inherit;
		transition: all var(--transition-fast);
	}

	.theme-selector select:focus {
		outline: none;
		border-color: var(--border-light);
		box-shadow: 0 0 0 1px var(--border-light);
	}

	/* The status cluster + layout controls shrink before the row ever has to
	   clip: the theme select truncates, the provider chip ellipsizes, the
	   layout buttons go icon-only, and the keyboard hint drops out. The
	   guaranteed empty .topbar-center strip absorbs the freed space so there
	   is always a draggable gap. */
	.theme-selector {
		min-width: 0;
	}
	.theme-selector select {
		max-width: 120px;
		text-overflow: ellipsis;
		white-space: nowrap;
		overflow: hidden;
	}
	.layout-controls {
		min-width: 0;
		flex-shrink: 0;
	}

	/* Narrow window: layout buttons → icon-only, drop the kb hint. */
	@media (max-width: 1180px) {
		.layout-btn .btn-label {
			display: none;
		}
		.layout-btn {
			padding: 6px 8px;
		}
		.kb-hint {
			display: none;
		}
	}

	/* Very narrow: drop the brand text (logo medallion remains) + the
	   "Theme:" label so the select keeps its room. The provider chip is
	   scoped to ProviderStatus.svelte (own max-width + ellipsis) and the
	   kb hint is already dropped by the first breakpoint. */
	@media (max-width: 900px) {
		.logo-text {
			display: none;
		}
		.theme-selector label {
			display: none;
		}
		.theme-selector select {
			max-width: 96px;
		}
	}

	/* Narrow desktop: the status cluster shrinks (theme label drops, select
	   caps) instead of clipping under the window controls. */
	@media (max-width: 1500px) {
		.theme-selector label { display: none; }
		.theme-selector select { max-width: 110px; }
	}

	/* Phone widths (incl. the 9:16 Portrait window): the chrome row must
	   never crowd the OS window buttons — drop the status cluster and the
	   frame-step group (carousel nav/arrows cover stepping), shrink the
	   drag gap, cap the projects button. */
	@media (max-width: 640px) {
		.theme-selector,
		.topbar-status {
			display: none;
		}
		.frame-step {
			display: none;
		}
		.topbar-center {
			min-width: 8px;
			flex-basis: 8px;
		}
		.frame-top {
			gap: 8px;
			padding: 6px 8px;
		}
		.bins-btn {
			max-width: 34vw;
		}
	}

	/* The profile row (avatar + name + Settings + Logout) was moved to the
	   compact ProfilePanel; the user-section / user-badge / logout styles
	   that lived here are gone with it. */
	/* Mobile Bins entry (final-presets R5): project switcher lives in the
	   chrome row at ≤900px, where the Bins column is an off-canvas drawer. */
	.bins-btn {
		display: none;
		align-items: center;
		gap: 5px;
		font: inherit;
		font-size: 11px;
		color: var(--text-primary);
		max-width: min(150px, 32vw);
		background-color: var(--bg-tertiary);
		/* Physical raised button: dither inclusions over diagonal accent /
		   warning inlay stripes under a top-lit convex gradient. */
		background-image:
			radial-gradient(rgba(255, 255, 255, 0.16) 1px, transparent 1.6px),
			repeating-linear-gradient(135deg, color-mix(in srgb, var(--accent-color, #59b5ff) 26%, transparent) 0 6px, transparent 6px 12px),
			repeating-linear-gradient(45deg, color-mix(in srgb, var(--warning-color, #f0a35e) 16%, transparent) 0 5px, transparent 5px 11px),
			linear-gradient(180deg, rgba(255, 255, 255, 0.16), rgba(255, 255, 255, 0) 45%, rgba(0, 0, 0, 0.3));
		background-size: 5px 5px, 100% 100%, 100% 100%, 100% 100%;
		border: 1px solid color-mix(in srgb, var(--accent-color, #59b5ff) 45%, var(--border));
		border-radius: 6px;
		padding: 5px 9px;
		cursor: pointer;
		white-space: nowrap;
		flex: none;
		box-shadow:
			inset 0 1px 0 rgba(255, 255, 255, 0.22),
			inset 0 -2px 3px rgba(0, 0, 0, 0.35),
			0 2px 5px rgba(0, 0, 0, 0.4);
	}
	.bins-btn:hover {
		border-color: var(--accent-color, #59b5ff);
	}
	.bins-btn:active {
		transform: translateY(1px);
		box-shadow:
			inset 0 2px 4px rgba(0, 0, 0, 0.4),
			0 1px 2px rgba(0, 0, 0, 0.35);
	}
	.bins-label {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.bins-chev { flex: none; opacity: 0.75; }
	@media (max-width: 900px) {
		.bins-btn {
			display: inline-flex;
		}
	}
	/* Portrait layout takes the mobile variant at any width (R5 rev2);
	   single mode has no Bins column to open. */
	.frame[data-layout='portrait'] .bins-btn {
		display: inline-flex;
	}
	.frame[data-layout='single'] .bins-btn {
		display: none;
	}

</style>
