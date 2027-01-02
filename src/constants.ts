const APP_VERSION = '0.8.0-pre-alpha';

// Footer / attribution copy. The repo lives at hi4c0ck/visionMachine and
// the copyright holder is @HorizonesMachines (see NOTICE.md / LICENSE); the
// footer shows the name as two words: "Horizones Machines".
const REPO_URL = 'https://github.com/hi4c0ck/visionMachine';
const COPYRIGHT = '© 2026 Horizones Machines. All rights reserved.';

const APP_CONSTANTS = {
  strings: {
    appName: 'VisionMachine',
    version: APP_VERSION,
    repoUrl: REPO_URL,
    copyright: COPYRIGHT,
    welcomeTitle: 'Welcome to VisionMachine',
    enterName: 'Enter your name to continue',
    namePlaceholder: 'Your name...',
    getStarted: 'Get Started',
    logout: 'Logout',
    
    // Sidebar
    project: 'Projects',
    createProject: 'Create Project',
    sessions: 'Sessions',
    specifyPath: 'Specify Path',
    create: 'Create',
    cancel: 'Cancel',
    addSession: '+ Add Session',
    
    // Composer
    selectSession: 'Select a Session',
    selectSessionHint: 'Choose or create a session from the project panel to start editing',
    globalPrompt: 'GLOBAL',
    addGlobalPrompt: 'Click to add global prompt',
    pipe: 'Pipe',
    length: 'Length',
    frames: 'frames',
    addSegment: 'Add Segment',
    // Timeline guided empty state (zero zones): single CTA + one-line
    // explanation + the ghost example tag it previews.
    zonesEmptyCta: 'Add first zone',
    zonesEmptyHint: 'A zone is a time span of this shot; instructions — camera, lighting, effect — live inside it.',
    zonesEmptyGhostTag: 'Camera · Pan left',
    qLabel: 'Q',
    cLabel: 'C',
    
    // Tools
    preview: 'Preview',
    settings: 'Settings',
    stats: 'Stats',
    generate: 'Generate',
    noPreview: 'No preview available',
    noPreviewHint: 'Generate your first video to see results here',
    selectToPreview: 'Select a session to preview',
    fps: 'FPS',
    resolution: 'Resolution',
    orientation: 'Orientation',
    quality: 'Quality (Q)',
    creativity: 'Creativity (C)',
    sessionsCount: 'Sessions',
    framesCount: 'Frames',
    generationsCount: 'Generations',

    // Generation flow
    taskNotFinished: 'Task not finished',
    generationComplete: 'Generation complete',
    generationCancelled: 'Generation cancelled',
    generationFailed: 'Generation failed',
    refNotAccessible: 'Reference not accessible',
    generationInProgress: 'Generation already in progress',
    sessionGenRoadmap: 'Session generation (all pipes) is on the roadmap',
    sessionGenerate: 'Generate session',
    sessionGenerateHint: 'Run every pipe in order',
    sessionSaveAs: 'Save As',
    sessionSaveAsCopy: 'Copy session & run there',
    sessionSaveAsCopying: 'Copying…',
    sessionPipes: 'Pipes',
    sessionModels: 'Models',
    sessionRunStats: 'Run stats',
    // T5.4.1a.1: the CUT timebase (the exact rational editing fps), shown
    // separately from the whole-number run-scoped generation `fps`.
    sessionCutTimebase: 'Cut timebase',
    sessionCutTimebaseHint: 'Exact editing rate (the timeline coordinate)',
    sessionRunOptions: 'Run options',
    sessionReady: 'Ready',
    sessionGenerating: 'Starting…',
    sessionApplyToSession: 'Apply to session',
    sessionApplyToSessionHint: 'Also save these edits to the session (off = run-only override)',
    sessionFailurePolicy: 'Failure policy',
    sessionStopPolicy: 'Stop on first error',
    sessionContinuePolicy: 'Continue with healthy pipes',
    sessionAutoCompose: 'Auto-compose session video',
    sessionPipeForceLastFrame: 'Force last frame',
    sessionPipeForceLastFrameHint:
      "On: this pipe's first keyframe is (re)snap'd from the previous pipe's last frame — created when missing, overwritten when settled. Off: a missing first keyframe is filled automatically and an existing one is kept.",
    sessionForceAll: 'Force last frame — all',
    sessionTrimAll: '8f boundary trim — all',
    sessionTrimAllHint:
      'Experimental: check/uncheck the 8-frame boundary trim on every interior pipe at once. On: each trimmed pipe loses one 8n+1 keyframe interval off its clip head so the session-video splice lands in stable content (re-encode). Off: classic lossless back-to-back splice.',
    // Item 8: honest Q/C support notes at the sliders (live-probed 2026-11-19).
    qcSupportImg2ImgOnly:
      'Q/C apply to img2img keyframes (with a reference image) — inverted to the provider\'s guidance scale at the wire. txt2img and video: not supported by the provider.',
    qcSupportNone:
      'Q/C are logged only — the current image model does not accept them (video models never do).',
    // Item 10: compose-select modal (pipe selection + signed boundary cuts).
    composeSelectTitle: 'Compose session video',
    composeSelectHint: 'Pick the pipes to splice and set each boundary cut',
    composeSelectAll: 'All',
    composeSelectNone: 'None',
    composeBoundaryMaster: 'All boundaries',
    composeBoundaryHint:
      'Negative cuts frames off the PREVIOUS pipe\'s tail; positive cuts frames off the NEW pipe\'s head; 0 = classic lossless splice. Any non-zero cut re-encodes.',
    composeBoundaryZero: '0 · lossless splice',
    composeBoundaryMixed: 'mixed',
    composeNoGen: 'not generated',
    composeGenDone: 'generated',
    composeReencode: 're-encode',
    composeConfirm: 'Compose',
    sessionCatchLastFrameNote:
      "Each pipe's empty first keyframe is auto-filled with the previous pipe's last frame as they run. Tick \"Force last frame\" on a specific pipe to overwrite its settled first keyframe.",
    sessionCancelAll: 'Cancel all',
    sessionGroupRunning: 'Session generation running',
    sessionGroupStale: 'Generation state is stale — app restarted',
    sessionGroupComplete: 'Session generation complete',
    sessionGroupCancelled: 'Session generation cancelled',
    composeSessionVideo: 'Compose session video',
    composeSessionVideoHint: 'Splice every generated pipe into one session video',
    composeSessionNoFfmpeg: 'Compose needs ffmpeg — Full build, a path in Settings → Tools, or a system ffmpeg',
    composeSessionNoSources: 'No generated pipe videos to compose yet',
    composeSessionDone: 'Session video ready',

    // Frame carousel (top-panel mode)
    frameCarousel: 'Frame carousel',
    frameCarouselHint: 'Browse frames in 8-frame steps — center frame live, neighbors decoded',
    frameCarouselToPlayback: 'Back to playback',
    frameLabel: 'Frame',
    frameThumbnails: 'Frame thumbnails',
    frameNavPrev: 'Previous frame',
    frameNavNext: 'Next frame',
    immersiveSnaps: 'Immersive Snaps — dissolve treatment',
    immersiveSnapsHint: 'On: accent dissolve on frame moves. Off: plain strip.',
    autoScrollSteady: 'Auto-scroll — steady slow pace',
    autoScrollFast: 'Auto-scroll — fast snaps with 0.8s idle at each',
    autoScroll: 'Auto-scroll frames',
    frameStepPrev: 'Step back 8 frames',
    frameStepNext: 'Step forward 8 frames',
    frameStepDisabled: 'At a frame boundary',
    framePrevDisabled: 'At the first frame',
    frameNextDisabled: 'At the last frame',
    promptCopied: 'Prompt copied',
    openInPreview: 'Open in preview',

    // Top-panel playback cluster (2a/2b)
    playbackControls: 'Playback controls',
    loopHint: 'Loop playback',
    speedLabel: 'Playback speed',
    scrubLabel: 'Seek position',
    playOutside: 'Play outside',
    playOutsideHint: 'Open in the system video player',
    sessionVideoBadgeHint: 'Composed full-session video',
    openSessionPreviewHint: 'Show the composed session video in the top panel',

    // Keyboard layer (2e)
    kbShortcutsHint: 'Keyboard shortcuts',
    kbStep: 'step 8 frames',
    kbPlay: 'play / pause',
    kbEsc: 'exit carousel',
    kbGroupPlayback: 'Playback',
    kbGroupEditing: 'Editing',
    kbFrameStep1: 'step 1 frame',
    kbShuttle: 'shuttle',
    kbHomeEnd: 'first / last frame',
    kbUndo: 'undo',
    kbRedo: 'redo',
    kbSave: 'save now',
    kbNewSession: 'new session',
    kbDuplicate: 'duplicate session',
    kbDeletePipe: 'delete active pipe',
    kbGenerate: 'generate session',
    
    // Modals
    addKeyframe: 'Add Keyframe Image',
    url: 'URL',
    textToImg: 'Text→Img',
    imgToImg: 'Img→Img',
    pasteImageUrl: 'Paste image URL...',
    describeImage: 'Describe the image...',
    referenceImage: 'Reference image URL...',
    editSegment: 'Edit Segment',
    addSegmentType: 'Add Segment',
    selectType: 'Select segment type to add:',
    editGlobalPrompt: 'Edit Global Prompt',
    globalPromptLabel: 'Global Prompt:',
    enterGlobalPrompt: 'Enter global prompt text...',
    createProjectModal: 'Create New Project',
    projectName: 'Project Name',
    projectNamePlaceholder: 'Enter project name...',
    customPath: 'Custom Path',
    customPathPlaceholder: 'C:\\Projects\\MyProject',
    createSessionModal: 'Create New Session',
    sessionName: 'Session Name',
    sessionNamePlaceholder: 'Enter session name...',

    // Voice modal (Cut tab): the enter / record / listen / tune flow.
    // All cut-panel UI copy lives here so it is localizable (the source
    // tree itself stays English-only).
    voiceTitle: 'Voice',
    voiceTrackWord: 'track',
    voiceEditSub: 'editing the lane — changes apply in place',
    voiceAddSub: 'record · listen · to the timeline',
    voiceEngine: 'engine:',
    voiceEngineExternal: 'external tool',
    voiceEngineSine: 'sine (DSP tone)',
    voiceEngineStand: 'stand',
    voiceEngineNone: 'none (silent placeholder)',
    voiceEngineNoneTitle: 'No voice block registered — TTS stays a silent placeholder',
    voiceClose: 'Close',
    voiceBusyAria: 'Voice processing in progress',
    voiceBusyLabel: 'Processing…',
    voiceTabText: 'Text → TTS',
    voiceTabRec: 'Record',
    voiceTextPlaceholder: 'Type the text to speak… e.g. “Deep in the forest stood a dark tower…”',
    voiceTextAria: 'TTS text',
    voiceGenerate: 'Generate & listen',
    voiceConvertTo: 'Convert to profile',
    voiceListenTts: 'Listen to TTS',
    voiceRealAudio: 'Real dubbing (external tool)',
    voiceSineCaption: 'DSP tone/preset (sine stand): a calibration tone, not speech. For real speech — an external RVC/TTS tool (voice-block, backend:cmd)',
    voiceNoneCaption: 'Silent placeholder: no voice block registered',
    voiceRecStop: 'Stop',
    voiceRecAgain: 'Record again',
    voiceRec: 'Record',
    voiceRecLevelAria: 'Recording — mic level',
    voiceMicCap: 'Voice from microphone',
    voiceListenRec: 'Listen to the recording',
    voiceRecAdded: 'Added to the timeline as',
    voiceRvcCap: 'RVC: audio → audio · external vision-voice-engine',
    voiceProfileLbl: 'Voice (bank profile)',
    voiceTuningLbl: 'Tuning',
    voiceSpeedLbl: 'Speed',
    voicePitchLbl: 'Pitch',
    voicePitchUnit: 'st',
    voiceCommitTts: 'Add to timeline',
    voiceCommitTtsRvc: 'Add to timeline (RVC)',
    voiceDoneRec: 'Done — recording in the timeline',
    voiceCancel: 'Cancel',
    voiceLabelPrefix: 'Voice',
    voiceRecordingPrefix: 'Recording',
    voiceQuiet: '(quiet)',
    voiceRecNotSaved: 'Recording was not saved:',
    voiceMicUnavailable: 'Microphone unavailable:',
    // CutSound voice-row hints
    soundHintEdit: 'Edit the voice lane (text / recording / RVC)',
    soundHintPlay: 'Play the lane (shared player)',
    soundHintMap: 'Lane mapping: whole film OR a segment on each selected pipe',
    soundMapWord: 'map',
    soundMapWhole: 'whole film',
    soundAddVoiceTitle: 'Add a voice lane (text → TTS or mic recording)',
    soundAddVoice: '+ Voice',
    soundRecRvcHint: 'mic recording + RVC conversion',
    soundRecHint: 'mic recording',
    soundTtsRvcHint: 'text → TTS + RVC conversion',
    soundTtsHint: 'text → TTS',
    // CutSpine edge grips
    spineInEdge: 'IN edge',
    spineOutEdge: 'OUT edge',
    // T5.2: pre-compose audio-composition validation gate (contract §7/§9).
    cutValidateBlocking: 'Audio composition has blocking errors — fix before composing',
    cutValidateWarnings: 'Audio composition has warnings',
    cutValidateClean: 'Audio composition is renderable',
    cutComposeBlocked: 'Compose blocked by the audio-composition validation gate',

    // ── T5.4.2: the shared Cut Timeline viewport (CutTimelineViewport) ─────
    // The viewport's own copy. Dynamic values (frame numbers, pipe names,
    // lane names) stay rendered inline — only the STATIC phrases localize.
    ctvAll: 'All',
    ctvVideo: 'Video',
    ctvNoLanes: 'No audio lanes yet — add one below to place sound on the timeline.',
    ctvTailPrefix: 'Audio runs',
    ctvTailMid: 'frames past the video (kept visible + playable)',
    ctvAudioTail: 'audio tail +',
    ctvPanTimeline: 'Pan the timeline to this frame',
    ctvSetPlayhead: 'Set the playhead frame',
    ctvSelectPlacement: 'Select this audio placement',
    ctvGripMove: 'Move the placement start',
    ctvGripResize: 'Resize the placement',
    ctvGripDragMove: 'Drag to move the start',
    ctvGripDragResize: 'Drag to resize',
    ctvZoomIn: 'Zoom in',
    ctvZoomOut: 'Zoom out',
    ctvReadoutTitle: 'Project frame / timecode',
  },
  
  themes: [
    { id: 'jetbrains-dark', name: 'JetBrains Dark' },
    { id: 'steel-dark', name: 'Steel Machinery Dark' },
    { id: 'light', name: 'Light' },
  ],
  
  fpsPresets: [18, 24, 30, 48, 60],

  // T5.4.1a.1: the CUT timebase options as EXACT rationals (the editing
  // coordinate), distinct from the whole-number `fpsPresets` engine rates.
  // The fractional NTSC rates are stored as 30000/1001 (29.97) and
  // 24000/1001 (23.976), never the float 29.97 / 23.976. The label is the
  // display value (a number, like fpsPresets — not localized copy).
  fpsRationals: [
    { label: '24', num: 24, den: 1 },
    { label: '25', num: 25, den: 1 },
    { label: '30', num: 30, den: 1 },
    { label: '29.97', num: 30000, den: 1001 },
    { label: '23.976', num: 24000, den: 1001 },
  ],
  
  resolutions: ['480p', '720p', '1080p'],
  
  orientations: ['horizontal', 'vertical', 'square'],
  
  tagTypes: ['scene', 'camera', 'rotation', 'lighting', 'effect', 'zoom', 'transition'] as const,
};

export { APP_CONSTANTS, APP_VERSION };
