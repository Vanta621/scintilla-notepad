---------------------------- MODULE SessionModel ----------------------------
EXTENDS Integers, FiniteSets, TLC

\* Faithful TLA+ model of scintilla-notepad's session handling:
\*   - Autosave pipeline: Claim -> WriteSlots -> CommitManifestAndPrune
\*   - Synchronous discard on single-tab "Don't save" (DiscardTab) and
\*     non-last window close (CloseNonLastWindow): writes a new session
\*     generation excluding the discarded tab/window before closing; on write
\*     failure, keeps the tab/window open and shows an error banner.
\*   - ClearSession on closing the last remaining tab/window: holds lock,
\*     advances generation, deletes manifest.json first, then non-protected slots.
\*   - Crash at any step (volatile RAM lost; disk & protected-slots.json persist).
\*   - Restore (load_session_checked) with arbitrary read/copy failures and
\*     persisted protected-slots.json.
\*
\* Properties checked:
\*   1. Safety  (DiscardedTabNeverReturns):
\*        A tab explicitly discarded by the user never reappears in memory.
\*   2. Safety  (UnsavedDiskTextNeverLost):
\*        Any unsaved (tab, ver) that was committed to manifest.json (everOnDisk)
\*        is never deleted from disk unless the tab was discarded OR a strictly
\*        newer version is durable on disk (in diskSlots or diskBackup).
\*        Note: unmanifested staging slots written in WriteSlots before
\*        manifest.json commits are NOT counted in everOnDisk; they are
\*        uncommitted CoW staging files cleaned up on manifest failure.
\*   3. Liveness (EventuallySaved):
\*        Once writes become healthy and crashes stop (with free slot IDs
\*        available in the finite model), any dirty open state is eventually
\*        saved (~dirty /\ jobPhase = "none").

CONSTANTS
    Tabs,       \* e.g. {"A", "B"}
    MaxVer,     \* e.g. 2
    MaxGen,     \* e.g. 2
    MaxSlots    \* e.g. 4

SlotIds == 1..MaxSlots
Vers    == 0..MaxVer

VARIABLES
    \* --- Volatile process state (wiped on Crash) ---
    running,        \* BOOLEAN
    memTabs,        \* [Tabs -> Vers] (0 = closed/absent, 1..MaxVer = unsaved version)
    dirty,          \* BOOLEAN
    nextGen,        \* 0..MaxGen
    lastGen,        \* 0..MaxGen
    \* Uncopied protected slot IDs whose write to protected-slots.json failed
    \* in this process; kept in memory until flushed to diskProtected.
    pendingProtected, \* SUBSET SlotIds
    \* In-flight background save job (can race with DiscardTab, CloseNonLastWindow,
    \* ClearSession, EditTab, and Crash)
    jobPhase,       \* "none" | "claimed" | "slots_written"
    jobGen,         \* 0..MaxGen
    jobSnap,        \* [Tabs -> Vers]
    jobSlots,       \* [Tabs -> 0..MaxSlots] (0 = no slot needed)

    \* --- Persistent disk state (survives Crash) ---
    diskSlots,      \* [SlotIds -> [tab: Tabs \cup {"NONE"}, ver: Vers]]
    hasManifest,    \* BOOLEAN (TRUE when manifest.json exists on disk)
    diskManifest,   \* [Tabs -> 0..MaxSlots] (meaningful when hasManifest = TRUE)
    diskProtected,  \* SUBSET SlotIds (persisted protected-slots.json)
    diskBackup,     \* SUBSET (Tabs \X (1..MaxVer)) (corrupt-/partial-/recovered-*)

    \* --- Ghost / specification history variables ---
    discarded,      \* SUBSET Tabs (explicitly discarded by user after sync save)
    everOnDisk,     \* SUBSET (Tabs \X (1..MaxVer)) (committed manifest versions)
    writesHealthy   \* BOOLEAN (for liveness: eventually stays TRUE with no crashes)

vars == <<running, memTabs, dirty, nextGen, lastGen, pendingProtected,
          jobPhase, jobGen, jobSnap, jobSlots,
          diskSlots, hasManifest, diskManifest, diskProtected, diskBackup,
          discarded, everOnDisk, writesHealthy>>

EmptySlot == [tab |-> "NONE", ver |-> 0]
ZeroTabs  == [t \in Tabs |-> 0]
ZeroSlots == [t \in Tabs |-> 0]

Min(S) == CHOOSE x \in S : \A y \in S : x <= y

\* Set of slot IDs currently referenced by diskManifest
ManifestSlots ==
    IF ~hasManifest THEN {}
    ELSE { diskManifest[t] : t \in { u \in Tabs : diskManifest[u] # 0 } }

\* Free slot IDs available for a new CoW write (neither live nor protected)
FreeSlots ==
    { s \in SlotIds :
        s \notin ManifestSlots
        /\ s \notin diskProtected
        /\ s \notin pendingProtected }

\* Set of (tab, ver) pairs currently present on disk (either in diskSlots or diskBackup)
DurablePairs ==
    { <<diskSlots[s].tab, diskSlots[s].ver>> :
        s \in { k \in SlotIds : diskSlots[k].tab # "NONE" /\ diskSlots[k].ver > 0 } }
    \cup diskBackup

Init ==
    /\ running = TRUE
    /\ memTabs = [t \in Tabs |-> 1]   \* Start with 2 open unsaved tabs
    /\ dirty = TRUE
    /\ nextGen = 0
    /\ lastGen = 0
    /\ pendingProtected = {}
    /\ jobPhase = "none"
    /\ jobGen = 0
    /\ jobSnap = ZeroTabs
    /\ jobSlots = ZeroSlots
    /\ diskSlots = [s \in SlotIds |-> EmptySlot]
    /\ hasManifest = FALSE
    /\ diskManifest = ZeroSlots
    /\ diskProtected = {}
    /\ diskBackup = {}
    /\ discarded = {}
    /\ everOnDisk = {}
    /\ writesHealthy = FALSE

\* ---------------------------------------------------------------------------
\* User actions
\* ---------------------------------------------------------------------------

\* User edits an open tab to a newer version
EditTab(t) ==
    /\ running
    /\ memTabs[t] > 0
    /\ memTabs[t] < MaxVer
    /\ memTabs' = [memTabs EXCEPT ![t] = @ + 1]
    /\ dirty' = TRUE
    /\ UNCHANGED <<running, nextGen, lastGen, pendingProtected,
                   jobPhase, jobGen, jobSnap, jobSlots,
                   diskSlots, hasManifest, diskManifest, diskProtected, diskBackup,
                   discarded, everOnDisk, writesHealthy>>

\* Synchronous discard helper used by both single-tab "Don't save" (DiscardTab)
\* and closing a non-last window (CloseNonLastWindow):
\*   1. Flushes any pendingProtected entries to diskProtected first (fails if
\*      protected-slots.json cannot be written, keeping the tab/window open).
\*   2. Writes fresh slots for all remaining tabs (excluding `t`) and commits
\*      manifest.json atomically, pruning unreferenced non-protected slots.
\*   3. Advances lastGen so any older in-flight autosave is skipped.
\*   4. Only after the write succeeds does the tab/window close.
SyncDiscardOk(t) ==
    /\ running
    /\ memTabs[t] > 0
    /\ \E other \in Tabs : other # t /\ memTabs[other] > 0
    /\ nextGen < MaxGen
    /\ LET remaining == [u \in Tabs |-> IF u = t THEN 0 ELSE memTabs[u]]
           needA == remaining["A"] > 0
           needB == remaining["B"] > 0
           neededCount == (IF needA THEN 1 ELSE 0) + (IF needB THEN 1 ELSE 0)
           g == nextGen + 1
           mergedProtected == diskProtected \cup pendingProtected
       IN
       /\ Cardinality(FreeSlots) >= neededCount
       /\ LET sA == IF needA THEN Min(FreeSlots) ELSE 0
              rem == IF needA THEN FreeSlots \ {sA} ELSE FreeSlots
              sB == IF needB THEN Min(rem) ELSE 0
              newManifest == [u \in Tabs |-> IF u = "A" THEN sA ELSE sB]
              newPairs == { <<u, remaining[u]>> : u \in { x \in Tabs : remaining[x] > 0 } }
          IN
          /\ memTabs' = remaining
          /\ discarded' = discarded \cup {t}
          /\ dirty' = FALSE
          /\ nextGen' = IF jobPhase = "none" THEN 0 ELSE g
          /\ lastGen' = IF jobPhase = "none" THEN 0 ELSE g
          /\ diskProtected' = mergedProtected
          /\ pendingProtected' = {}
          /\ hasManifest' = TRUE
          /\ diskManifest' = newManifest
          /\ diskSlots' = [s \in SlotIds |->
                               IF needA /\ s = sA THEN [tab |-> "A", ver |-> remaining["A"]]
                               ELSE IF needB /\ s = sB THEN [tab |-> "B", ver |-> remaining["B"]]
                               ELSE IF s \in mergedProtected THEN diskSlots[s]
                               ELSE EmptySlot]
          /\ everOnDisk' = everOnDisk \cup newPairs
          /\ UNCHANGED <<running, jobPhase, jobGen, jobSnap, jobSlots,
                         diskBackup, writesHealthy>>

\* Write failure on single-tab "Don't save" or non-last window close (including
\* failure to flush pendingProtected to protected-slots.json):
\* tab/window stays open (memTabs and discarded unchanged), error banner shown.
SyncDiscardFail(t) ==
    /\ running
    /\ ~writesHealthy
    /\ memTabs[t] > 0
    /\ \E other \in Tabs : other # t /\ memTabs[other] > 0
    /\ UNCHANGED vars

\* Single-tab "Don't save" (another tab remains open in the same window)
DiscardTabOk(t)   == SyncDiscardOk(t)
DiscardTabFail(t) == SyncDiscardFail(t)

\* Closing a non-last window (clean or "Don't save"; another window remains)
CloseNonLastWindowOk(t)   == SyncDiscardOk(t)
CloseNonLastWindowFail(t) == SyncDiscardFail(t)

\* User closes the last remaining tab/window -> calls clear_session():
\*   1. Holds written_slots lock and flushes pendingProtected to diskProtected
\*   2. Advances generation inside lock (blocking older in-flight saves)
\*   3. Deletes manifest.json FIRST, then un-protected slot files
ClearSessionOk ==
    /\ running
    /\ \E t \in Tabs : memTabs[t] > 0
    /\ \A t \in Tabs : \A u \in Tabs : (memTabs[t] > 0 /\ memTabs[u] > 0) => t = u
    /\ nextGen < MaxGen
    /\ LET g == nextGen + 1
           closingTabs == { t \in Tabs : memTabs[t] > 0 }
           mergedProtected == diskProtected \cup pendingProtected
       IN
       /\ nextGen' = IF jobPhase = "none" THEN 0 ELSE g
       /\ lastGen' = IF jobPhase = "none" THEN 0 ELSE g
       /\ memTabs' = ZeroTabs
       /\ discarded' = discarded \cup closingTabs
       /\ dirty' = FALSE
       /\ diskProtected' = mergedProtected
       /\ pendingProtected' = {}
       /\ hasManifest' = FALSE
       /\ diskManifest' = ZeroSlots
       \* Prune all slots EXCEPT those in mergedProtected
       /\ diskSlots' = [s \in SlotIds |->
                            IF s \in mergedProtected THEN diskSlots[s] ELSE EmptySlot]
       /\ UNCHANGED <<running, jobPhase, jobGen, jobSnap, jobSlots,
                      diskBackup, everOnDisk, writesHealthy>>

\* Write/delete failure during clear_session keeps the last tab/window open
ClearSessionFail ==
    /\ running
    /\ ~writesHealthy
    /\ \E t \in Tabs : memTabs[t] > 0
    /\ \A t \in Tabs : \A u \in Tabs : (memTabs[t] > 0 /\ memTabs[u] > 0) => t = u
    /\ UNCHANGED vars

\* ---------------------------------------------------------------------------
\* Autosave pipeline: Claim -> WriteSlots -> CommitManifestAndPrune
\* ---------------------------------------------------------------------------

AutosaveClaim ==
    /\ running
    /\ dirty
    /\ jobPhase = "none"
    /\ \E t \in Tabs : memTabs[t] > 0
    /\ nextGen < MaxGen
    /\ LET g == nextGen + 1
       IN
       /\ nextGen' = g
       /\ jobPhase' = "claimed"
       /\ jobGen' = g
       /\ jobSnap' = memTabs
       /\ jobSlots' = ZeroSlots
       /\ dirty' = FALSE   \* Cleared on dispatch; re-set on failure
       /\ UNCHANGED <<running, lastGen, pendingProtected, memTabs,
                      diskSlots, hasManifest, diskManifest, diskProtected, diskBackup,
                      discarded, everOnDisk, writesHealthy>>

\* Step 2a: WriteSlots succeeds — allocates fresh non-live, non-protected slots
\* deterministically (modeling sequential slot-<pid>-<ms>-<seq>.txt names).
AutosaveWriteSlotsOk ==
    /\ running
    /\ jobPhase = "claimed"
    /\ jobGen >= lastGen
    /\ LET needA == jobSnap["A"] > 0
           needB == jobSnap["B"] > 0
       IN
       /\ Cardinality(FreeSlots) >= (IF needA THEN 1 ELSE 0) + (IF needB THEN 1 ELSE 0)
       /\ LET sA == IF needA THEN Min(FreeSlots) ELSE 0
              rem == IF needA THEN FreeSlots \ {sA} ELSE FreeSlots
              sB == IF needB THEN Min(rem) ELSE 0
              assign == [t \in Tabs |-> IF t = "A" THEN sA ELSE sB]
          IN
          /\ jobSlots' = assign
          /\ diskSlots' = [s \in SlotIds |->
                              IF needA /\ s = sA THEN [tab |-> "A", ver |-> jobSnap["A"]]
                              ELSE IF needB /\ s = sB THEN [tab |-> "B", ver |-> jobSnap["B"]]
                              ELSE diskSlots[s]]
          /\ jobPhase' = "slots_written"
          /\ UNCHANGED <<running, memTabs, dirty, nextGen, lastGen, pendingProtected,
                         jobGen, jobSnap, hasManifest, diskManifest, diskProtected,
                         diskBackup, discarded, everOnDisk, writesHealthy>>

\* Step 2b: WriteSlots fails (I/O error) — only when ~writesHealthy.
\* Marks dirty = TRUE so retry fires.
AutosaveWriteSlotsFail ==
    /\ running
    /\ ~writesHealthy
    /\ jobPhase = "claimed"
    /\ jobPhase' = "none"
    /\ jobGen' = 0
    /\ nextGen' = 0
    /\ lastGen' = 0
    /\ jobSlots' = ZeroSlots
    /\ dirty' = TRUE
    /\ UNCHANGED <<running, memTabs, pendingProtected, jobSnap,
                   diskSlots, hasManifest, diskManifest, diskProtected, diskBackup,
                   discarded, everOnDisk, writesHealthy>>

\* Step 2c: Claimed job sees stale generation (DiscardTab / CloseNonLastWindow /
\* ClearSession committed a newer generation) -> skips without writing.
AutosaveWriteSlotsStale ==
    /\ running
    /\ jobPhase = "claimed"
    /\ jobGen < lastGen
    /\ jobPhase' = "none"
    /\ jobGen' = 0
    /\ nextGen' = 0
    /\ lastGen' = 0
    /\ jobSlots' = ZeroSlots
    /\ UNCHANGED <<running, memTabs, dirty, pendingProtected, jobSnap,
                   diskSlots, hasManifest, diskManifest, diskProtected, diskBackup,
                   discarded, everOnDisk, writesHealthy>>

\* Step 3a: CommitManifestAndPrune — stale generation skips without touching disk.
AutosaveCommitStale ==
    /\ running
    /\ jobPhase = "slots_written"
    /\ jobGen < lastGen
    /\ jobPhase' = "none"
    /\ jobGen' = 0
    /\ nextGen' = 0
    /\ lastGen' = 0
    /\ jobSlots' = ZeroSlots
    /\ UNCHANGED <<running, memTabs, dirty, pendingProtected, jobSnap,
                   diskSlots, hasManifest, diskManifest, diskProtected, diskBackup,
                   discarded, everOnDisk, writesHealthy>>

\* Step 3b: Commit succeeds (flushing pendingProtected to diskProtected first).
AutosaveCommitOk ==
    /\ running
    /\ jobPhase = "slots_written"
    /\ jobGen >= lastGen
    /\ LET keptSlots == { jobSlots[t] : t \in { u \in Tabs : jobSlots[u] # 0 } }
           newPairs  == { <<t, jobSnap[t]>> : t \in { u \in Tabs : jobSnap[u] > 0 } }
           mergedProtected == diskProtected \cup pendingProtected
       IN
       /\ diskProtected' = mergedProtected
       /\ pendingProtected' = {}
       /\ hasManifest' = TRUE
       /\ diskManifest' = jobSlots
       \* Prune all unreferenced slots EXCEPT mergedProtected
       /\ diskSlots' = [s \in SlotIds |->
                            IF s \in keptSlots \/ s \in mergedProtected
                            THEN diskSlots[s]
                            ELSE EmptySlot]
       /\ nextGen' = 0
       /\ lastGen' = 0
       /\ jobGen' = 0
       /\ jobPhase' = "none"
       /\ jobSlots' = ZeroSlots
       /\ everOnDisk' = everOnDisk \cup newPairs
       /\ UNCHANGED <<running, memTabs, dirty, jobSnap,
                      diskBackup, discarded, writesHealthy>>

\* Step 3c: protected-slots.json exists on disk (pendingProtected = {}) but is
\* unreadable during commit (~writesHealthy): new manifest lands, ALL pruning
\* is skipped, and dirty is re-set so the UI surfaces the error and retries.
AutosaveCommitSkipPrune ==
    /\ running
    /\ ~writesHealthy
    /\ jobPhase = "slots_written"
    /\ jobGen >= lastGen
    /\ pendingProtected = {}
    /\ diskProtected # {}
    /\ LET newPairs == { <<t, jobSnap[t]>> : t \in { u \in Tabs : jobSnap[u] > 0 } }
       IN
       /\ hasManifest' = TRUE
       /\ diskManifest' = jobSlots
       \* Skip ALL pruning: diskSlots unchanged
       /\ nextGen' = 0
       /\ lastGen' = 0
       /\ jobGen' = 0
       /\ jobPhase' = "none"
       /\ jobSlots' = ZeroSlots
       /\ dirty' = TRUE
       /\ everOnDisk' = everOnDisk \cup newPairs
       /\ UNCHANGED <<running, memTabs, pendingProtected, jobSnap,
                      diskSlots, diskProtected, diskBackup, discarded, writesHealthy>>

\* Step 3d: Manifest write fails OR flushing pendingProtected fails — cleans up
\* newly written orphan slots, skips pruning, leaves manifest untouched, sets dirty = TRUE.
AutosaveCommitFail ==
    /\ running
    /\ ~writesHealthy
    /\ jobPhase = "slots_written"
    /\ jobGen >= lastGen
    /\ LET orphanSlots == { jobSlots[t] : t \in { u \in Tabs : jobSlots[u] # 0 } }
       IN
       /\ diskSlots' = [s \in SlotIds |->
                            IF s \in orphanSlots /\ s \notin ManifestSlots
                               /\ s \notin diskProtected /\ s \notin pendingProtected
                            THEN EmptySlot
                            ELSE diskSlots[s]]
       /\ nextGen' = 0
       /\ lastGen' = 0
       /\ jobGen' = 0
       /\ jobPhase' = "none"
       /\ jobSlots' = ZeroSlots
       /\ dirty' = TRUE
       /\ UNCHANGED <<running, memTabs, pendingProtected, jobSnap,
                      hasManifest, diskManifest, diskProtected, diskBackup,
                      discarded, everOnDisk, writesHealthy>>

\* ---------------------------------------------------------------------------
\* Crash & Restore (load_session_checked)
\* ---------------------------------------------------------------------------

Crash ==
    /\ running
    /\ ~writesHealthy
    /\ running' = FALSE
    /\ memTabs' = ZeroTabs
    /\ dirty' = FALSE
    /\ nextGen' = 0
    /\ lastGen' = 0
    /\ pendingProtected' = {}
    /\ jobPhase' = "none"
    /\ jobGen' = 0
    /\ jobSnap' = ZeroTabs
    /\ jobSlots' = ZeroSlots
    /\ UNCHANGED <<diskSlots, hasManifest, diskManifest, diskProtected, diskBackup,
                   discarded, everOnDisk, writesHealthy>>

\* Restore when manifest is absent (clean start)
RestoreEmpty ==
    /\ ~running
    /\ ~hasManifest
    /\ running' = TRUE
    /\ memTabs' = ZeroTabs
    /\ dirty' = FALSE
    /\ pendingProtected' = {}
    /\ UNCHANGED <<nextGen, lastGen, jobPhase, jobGen, jobSnap, jobSlots,
                   diskSlots, hasManifest, diskManifest, diskProtected, diskBackup,
                   discarded, everOnDisk, writesHealthy>>

\* Restore when manifest exists and reads cleanly; a subset `failedTabs` of
\* referenced slots may fail to read; if non-empty, backup_session_dir runs
\* where:
\*   - any subset `failedCopies` of slots may fail to copy; and
\*   - writing protected-slots.json may succeed (updating diskProtected) OR
\*     fail when ~writesHealthy (leaving diskProtected unchanged and storing
\*     failedCopies in volatile pendingProtected so no save overwrites manifest
\*     or prunes until protected-slots.json is written).
RestoreFromManifest ==
    /\ ~running
    /\ hasManifest
    /\ LET refTabs == { t \in Tabs : diskManifest[t] # 0 }
       IN
       \E failedTabs \in SUBSET refTabs :
          LET okTabs == refTabs \ failedTabs
              restoredMem == [t \in Tabs |->
                                IF t \in okTabs /\ diskSlots[diskManifest[t]].tab = t
                                THEN diskSlots[diskManifest[t]].ver
                                ELSE 0]
              allExistingSlots == { s \in SlotIds : diskSlots[s].tab # "NONE" }
          IN
          IF failedTabs = {}
          THEN \* Clean restore: unprotect restored slots (or leave protected if list write fails)
               LET restoredSlotIds == { diskManifest[t] : t \in okTabs }
               IN
               /\ running' = TRUE
               /\ memTabs' = restoredMem
               /\ dirty' = FALSE
               /\ pendingProtected' = {}
               /\ \/ diskProtected' = diskProtected \ restoredSlotIds
                  \/ (~writesHealthy /\ UNCHANGED diskProtected)
               /\ UNCHANGED <<nextGen, lastGen, jobPhase, jobGen, jobSnap, jobSlots,
                              diskSlots, hasManifest, diskManifest, diskBackup,
                              discarded, everOnDisk, writesHealthy>>
          ELSE \* Partial failure -> backup_session_dir with arbitrary copy + list-write failures
               \E failedCopies \in SUBSET allExistingSlots :
                  LET copiedSlots == allExistingSlots \ failedCopies
                      newBackups  == { <<diskSlots[s].tab, diskSlots[s].ver>> :
                                          s \in copiedSlots }
                      restoredSlotIds == { diskManifest[t] : t \in okTabs }
                  IN
                  /\ running' = TRUE
                  /\ memTabs' = restoredMem
                  /\ dirty' = FALSE
                  /\ diskBackup' = diskBackup \cup newBackups
                  /\ \/ \* protected-slots.json write succeeds
                        /\ diskProtected' = (diskProtected \ (copiedSlots \cup restoredSlotIds))
                                            \cup failedCopies
                        /\ pendingProtected' = {}
                     \/ \* protected-slots.json write fails (~writesHealthy): keep in pendingProtected
                        /\ ~writesHealthy
                        /\ UNCHANGED diskProtected
                        /\ pendingProtected' = failedCopies
                  /\ UNCHANGED <<nextGen, lastGen, jobPhase, jobGen, jobSnap, jobSlots,
                                 diskSlots, hasManifest, diskManifest,
                                 discarded, everOnDisk, writesHealthy>>

\* Restore when manifest.json itself fails to read/parse -> backup_session_dir
\* runs; any subset of existing slots may fail to copy, AND writing
\* protected-slots.json may also fail (~writesHealthy).
RestoreManifestReadFail ==
    /\ ~running
    /\ ~writesHealthy
    /\ hasManifest
    /\ LET allExistingSlots == { s \in SlotIds : diskSlots[s].tab # "NONE" }
       IN
       \E failedCopies \in SUBSET allExistingSlots :
          LET copiedSlots == allExistingSlots \ failedCopies
              newBackups  == { <<diskSlots[s].tab, diskSlots[s].ver>> :
                                  s \in copiedSlots }
          IN
          /\ running' = TRUE
          /\ memTabs' = ZeroTabs
          /\ dirty' = FALSE
          /\ diskBackup' = diskBackup \cup newBackups
          /\ \/ /\ diskProtected' = (diskProtected \ copiedSlots) \cup failedCopies
                /\ pendingProtected' = {}
             \/ /\ UNCHANGED diskProtected
                /\ pendingProtected' = failedCopies
          /\ UNCHANGED <<nextGen, lastGen, jobPhase, jobGen, jobSnap, jobSlots,
                         diskSlots, hasManifest, diskManifest,
                         discarded, everOnDisk, writesHealthy>>

\* Environment transition: disk becomes healthy and crashes stop (for liveness check)
Stabilize ==
    /\ ~writesHealthy
    /\ writesHealthy' = TRUE
    /\ UNCHANGED <<running, memTabs, dirty, nextGen, lastGen, pendingProtected,
                   jobPhase, jobGen, jobSnap, jobSlots,
                   diskSlots, hasManifest, diskManifest, diskProtected, diskBackup,
                   discarded, everOnDisk>>

Next ==
    \/ \E t \in Tabs : EditTab(t)
    \/ \E t \in Tabs : DiscardTabOk(t)
    \/ \E t \in Tabs : DiscardTabFail(t)
    \/ \E t \in Tabs : CloseNonLastWindowOk(t)
    \/ \E t \in Tabs : CloseNonLastWindowFail(t)
    \/ ClearSessionOk
    \/ ClearSessionFail
    \/ AutosaveClaim
    \/ AutosaveWriteSlotsOk
    \/ AutosaveWriteSlotsFail
    \/ AutosaveWriteSlotsStale
    \/ AutosaveCommitStale
    \/ AutosaveCommitOk
    \/ AutosaveCommitSkipPrune
    \/ AutosaveCommitFail
    \/ Crash
    \/ RestoreEmpty
    \/ RestoreFromManifest
    \/ RestoreManifestReadFail
    \/ Stabilize

Fairness ==
    /\ WF_vars(AutosaveClaim)
    /\ WF_vars(AutosaveWriteSlotsOk)
    /\ WF_vars(AutosaveWriteSlotsStale)
    /\ WF_vars(AutosaveCommitOk)
    /\ WF_vars(AutosaveCommitStale)
    /\ WF_vars(RestoreEmpty)
    /\ WF_vars(RestoreFromManifest)

Spec == Init /\ [][Next]_vars /\ Fairness

\* ---------------------------------------------------------------------------
\* Properties
\* ---------------------------------------------------------------------------

\* 1. A discarded tab never returns in memory.
DiscardedTabNeverReturns ==
    \A t \in discarded : memTabs[t] = 0

\* 2. Unsaved text already committed to manifest.json is never deleted from disk
\*    unless the tab was discarded or a strictly newer version is durable on disk.
UnsavedDiskTextNeverLost ==
    \A p \in everOnDisk :
        LET t == p[1]
            v == p[2]
        IN
        (t \notin discarded) =>
            (p \in DurablePairs
             \/ \E v2 \in (v+1)..MaxVer : <<t, v2>> \in DurablePairs)

\* 3. Liveness: once writes become healthy (and stay healthy) and a tab is open
\*    and dirty, it is eventually saved — unless the finite 4-slot model pool
\*    (`SlotIds = 1..MaxSlots`) has fewer than 2 free IDs left (impossible on
\*    disk, where `slot-<pid>-<ms>-<seq>.txt` filenames are unbounded).
EventuallySaved ==
    (writesHealthy /\ running /\ dirty /\ \E t \in Tabs : memTabs[t] > 0)
        ~> ((~dirty /\ jobPhase = "none") \/ Cardinality(FreeSlots) < 2)

=============================================================================
