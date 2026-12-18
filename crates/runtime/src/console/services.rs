//! The game runtime's services, answered on this machine with no network:
//! task queues and asynchronous calls ([`super::xtask`]), one local user
//! signed in offline, the package, the system, persistent local storage,
//! the title id, the display's HDR mode and network connectivity (none).
//!
//! Each runtime class's interfaces put IUnknown's three slots first, then
//! the functions of the interface chain in order; [`METHODS`] lists them
//! for the classes the game uses (for the log, and the slots below).
//! Anything that would need the Xbox network fails at once rather than
//! leaving an asynchronous call the game waits on.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use super::runtime_api::{implement, out};
use super::xtask::{self, E_INVALIDARG, E_POINTER, S_OK};

pub const THREADING: &str = "073b7dcb-1fcf-4030-94be-e3c9eb623428";
pub const USER: &str = "01acd177-91f9-4763-a38e-ccbb55ce32e0";
/// `IXUserGamertagImpl`: a side interface of the user class.
pub const USER_GAMERTAG: &str = "01acd177-91f9-4763-a38e-ccbb55ce32e0 cef4fac0-7676-4a94-a119-4c43f9eb5b74";
pub const PACKAGE: &str = "af406016-e850-4aa8-a88d-2f3dcb9dac7e";
pub const SYSTEM: &str = "e349bd1a-fc20-4e40-b99c-4178cc6b409f";
pub const LOCAL_STORAGE: &str = "f4faf4d4-2d04-4fce-b3e0-474a713a3e84";
pub const GAME: &str = "973a344e-24bf-4d0f-8457-56c534892b29";
pub const DISPLAY: &str = "03f0fe74-fdd9-4e5c-b630-f9339c47acc5";
pub const NETWORKING: &str = "37e56907-2f10-41e8-b72f-36edb185331a";
pub const ACCESSIBILITY: &str = "3e241977-6237-41e9-8559-102c2d9983f1";
pub const STORE: &str = "0dd112ac-7c24-448c-b92b-3960fb5bd30c";

/// Each class's functions from slot 3 on (`_`: a slot with no public name).
pub const METHODS: &[(&str, &str)] = &[
    (THREADING, "XAsyncGetStatus XAsyncGetResultSize XAsyncCancel XAsyncRun XAsyncBegin XAsyncBeginAlloc XAsyncSchedule XAsyncComplete XAsyncGetResult XTaskQueueCreate XTaskQueueCreateComposite XTaskQueueGetPort XTaskQueueDuplicateHandle XTaskQueueDispatch XTaskQueueCloseHandle XTaskQueueSubmitCallback XTaskQueueSubmitDelayedCallback XTaskQueueRegisterWaiter XTaskQueueUnregisterWaiter XTaskQueueTerminate XTaskQueueRegisterMonitor XTaskQueueUnregisterMonitor XTaskQueueGetCurrentProcessTaskQueue XTaskQueueSetCurrentProcessTaskQueue XThreadSetTimeSensitive XTaskQueueIsEmpty XThreadAssertNotTimeSensitive XThreadIsTimeSensitive"),
    (USER, "XUserDuplicateHandle XUserCloseHandle XUserCompare XUserGetMaxUsers XUserAddAsync XUserAddResult XUserGetLocalId XUserFindUserByLocalId XUserGetId XUserFindUserById XUserGetIsGuest XUserGetState _ XUserGetGamerPictureAsync XUserGetGamerPictureResultSize XUserGetGamerPictureResult XUserGetAgeGroup XUserCheckPrivilege XUserResolvePrivilegeWithUiAsync XUserResolvePrivilegeWithUiResult XUserGetTokenAndSignatureAsync XUserGetTokenAndSignatureResultSize XUserGetTokenAndSignatureResult XUserGetTokenAndSignatureUtf16Async XUserGetTokenAndSignatureUtf16ResultSize XUserGetTokenAndSignatureUtf16Result XUserResolveIssueWithUiAsync XUserResolveIssueWithUiResult XUserResolveIssueWithUiUtf16Async XUserResolveIssueWithUiUtf16Result XUserRegisterForChangeEvent XUserUnregisterForChangeEvent XUserGetSignOutDeferral XUserCloseSignOutDeferralHandle XUserAddByIdWithUiAsync XUserAddByIdWithUiResult XUserGetMsaTokenSilentlyAsync XUserGetMsaTokenSilentlyResult XUserGetMsaTokenSilentlyResultSize XUserIsStoreUser XUserPlatformRemoteConnectSetEventHandlers XUserPlatformRemoteConnectCancelPrompt XUserPlatformSpopPromptSetEventHandlers XUserPlatformSpopPromptComplete XUserIsSignOutPresent XUserSignOutAsync XUserSignOutResult"),
    (USER_GAMERTAG, "XUserGetGamertag"),
    (PACKAGE, "XPackageGetCurrentProcessPackageIdentifier XPackageIsPackagedProcess XPackageCreateInstallationMonitor XPackageCloseInstallationMonitorHandle XPackageGetInstallationProgress XPackageUpdateInstallationMonitor XPackageRegisterInstallationProgressChanged XPackageUnregisterInstallationProgressChanged XPackageGetUserLocale XPackageFindChunkAvailability XPackageEnumerateChunkAvailability XPackageChangeChunkInstallOrder XPackageInstallChunks XPackageInstallChunksAsync XPackageInstallChunksResult XPackageEstimateDownloadSize XPackageUninstallChunks _ _ XPackageUnregisterPackageInstalled XPackageMount XPackageGetMountPathSize XPackageGetMountPath XPackageCloseMountHandle _ XPackageEnumeratePackages XPackageRegisterPackageInstalled XPackageGetWriteStats _ XPackageUninstallUWPInstance XPackageEnumerateFeatures XPackageUninstallPackage XPackageEnumeratePackages XPackageRegisterPackageInstalled XPackageMountWithUiAsync XPackageMountWithUiResult XPackageEnumeratePackages XPackageRegisterPackageInstalled XPackageGetPackageKind"),
    (SYSTEM, "XSystemGetConsoleId XSystemGetXboxLiveSandboxId XSystemGetAppSpecificDeviceId XSystemHandleTrack XSystemIsHandleValid XSystemAllowFullDownloadBandwidth"),
    (LOCAL_STORAGE, "XPersistentLocalStorageGetPathSize XPersistentLocalStorageGetPath XPersistentLocalStorageGetSpaceInfo XPersistentLocalStoragePromptUserForSpaceAsync XPersistentLocalStoragePromptUserForSpaceResult XPersistentLocalStorageMountForPackage"),
    (super::gamesave::CLASS, "XGameSaveInitializeProvider XGameSaveInitializeProviderAsync XGameSaveInitializeProviderResult XGameSaveCloseProvider XGameSaveGetRemainingQuota XGameSaveGetRemainingQuotaAsync XGameSaveGetRemainingQuotaResult XGameSaveDeleteContainer XGameSaveDeleteContainerAsync XGameSaveDeleteContainerResult XGameSaveGetContainerInfo XGameSaveEnumerateContainerInfo XGameSaveEnumerateContainerInfoByName XGameSaveCreateContainer XGameSaveCloseContainer XGameSaveEnumerateBlobInfo XGameSaveEnumerateBlobInfoByName XGameSaveReadBlobData XGameSaveReadBlobDataAsync XGameSaveReadBlobDataResult XGameSaveCreateUpdate XGameSaveCloseUpdate XGameSaveSubmitBlobWrite XGameSaveSubmitBlobDelete XGameSaveSubmitUpdate XGameSaveSubmitUpdateAsync XGameSaveSubmitUpdateResult"),
    (STORE, "XStoreCreateContext XStoreCloseContextHandle XStoreQueryAssociatedProductsAsync XStoreQueryAssociatedProductsResult XStoreQueryProductsAsync XStoreQueryProductsResult XStoreQueryEntitledProductsAsync XStoreQueryEntitledProductsResult XStoreQueryProductForCurrentGameAsync XStoreQueryProductForCurrentGameResult XStoreQueryProductForPackageAsync XStoreQueryProductForPackageResult XStoreEnumerateProductsQuery XStoreProductsQueryHasMorePages XStoreProductsQueryNextPageAsync XStoreProductsQueryNextPageResult XStoreCloseProductsQueryHandle XStoreAcquireLicenseForPackageAsync XStoreAcquireLicenseForPackageResult XStoreIsLicenseValid XStoreCloseLicenseHandle XStoreCanAcquireLicenseForStoreIdAsync XStoreCanAcquireLicenseForStoreIdResult XStoreCanAcquireLicenseForPackageAsync XStoreCanAcquireLicenseForPackageResult XStoreQueryGameLicenseAsync XStoreQueryGameLicenseResult XStoreQueryAddOnLicensesAsync XStoreQueryAddOnLicensesResultCount XStoreQueryAddOnLicensesResult XStoreQueryConsumableBalanceRemainingAsync XStoreQueryConsumableBalanceRemainingResult XStoreReportConsumableFulfillmentAsync XStoreReportConsumableFulfillmentResult XStoreGetUserCollectionsIdAsync XStoreGetUserCollectionsIdResultSize XStoreGetUserCollectionsIdResult XStoreGetUserPurchaseIdAsync XStoreGetUserPurchaseIdResultSize XStoreGetUserPurchaseIdResult XStoreQueryLicenseTokenAsync XStoreQueryLicenseTokenResultSize XStoreQueryLicenseTokenResult _ _ _ XStoreShowPurchaseUIAsync XStoreShowPurchaseUIResult XStoreShowRateAndReviewUIAsync XStoreShowRateAndReviewUIResult XStoreShowRedeemTokenUIAsync XStoreShowRedeemTokenUIResult XStoreQueryGameAndDlcPackageUpdatesAsync XStoreQueryGameAndDlcPackageUpdatesResultCount XStoreQueryGameAndDlcPackageUpdatesResult XStoreDownloadPackageUpdatesAsync XStoreDownloadPackageUpdatesResult XStoreDownloadAndInstallPackageUpdatesAsync XStoreDownloadAndInstallPackageUpdatesResult XStoreDownloadAndInstallPackagesAsync XStoreDownloadAndInstallPackagesResultCount XStoreDownloadAndInstallPackagesResult XStoreQueryPackageIdentifier XStoreRegisterGameLicenseChanged XStoreUnregisterGameLicenseChanged XStoreRegisterPackageLicenseLost XStoreUnregisterPackageLicenseLost XStoreIsAvailabilityPurchasable XStoreAcquireLicenseForDurablesAsync XStoreAcquireLicenseForDurablesResult XStoreShowAssociatedProductsUIAsync XStoreShowAssociatedProductsUIResult XStoreShowProductPageUIAsync XStoreShowProductPageUIResult XStoreQueryAssociatedProductsForStoreIdAsync XStoreQueryAssociatedProductsForStoreIdResult XStoreQueryPackageUpdatesAsync XStoreQueryPackageUpdatesResultCount XStoreQueryPackageUpdatesResult XStoreShowGiftingUIAsync XStoreShowGiftingUIResult"),
    (GAME, "XGameGetXboxTitleId XLaunchNewGame XLaunchRestartOnCrash"),
    (DISPLAY, "_ XDisplayTryEnableHdrMode"),
    (NETWORKING, "XNetworkingQueryPreferredLocalUdpMultiplayerPort XNetworkingQueryPreferredLocalUdpMultiplayerPortAsync XNetworkingQueryPreferredLocalUdpMultiplayerPortAsyncResult XNetworkingRegisterPreferredLocalUdpMultiplayerPortChanged XNetworkingUnregisterPreferredLocalUdpMultiplayerPortChanged XNetworkingQuerySecurityInformationForUrlAsync XNetworkingQuerySecurityInformationForUrlAsyncResultSize XNetworkingQuerySecurityInformationForUrlAsyncResult XNetworkingQuerySecurityInformationForUrlUtf16Async XNetworkingQuerySecurityInformationForUrlUtf16AsyncResultSize XNetworkingQuerySecurityInformationForUrlUtf16AsyncResult XNetworkingVerifyServerCertificate XNetworkingGetConnectivityHint XNetworkingRegisterConnectivityHintChanged XNetworkingUnregisterConnectivityHintChanged XNetworkingQueryConfigurationSetting XNetworkingSetConfigurationSetting XNetworkingQueryStatistics"),
    (ACCESSIBILITY, "XClosedCaptionGetProperties XClosedCaptionSetEnabled XHighContrastGetMode XSpeechToTextSetPositionHint XSpeechToTextSendString XSpeechSynthesizerEnumerateInstalledVoices XSpeechSynthesizerCreate XSpeechSynthesizerCloseHandle XSpeechSynthesizerSetDefaultVoice XSpeechSynthesizerSetCustomVoice XSpeechSynthesizerCreateStreamFromText XSpeechSynthesizerCloseStreamHandle XSpeechSynthesizerGetStreamDataSize XSpeechSynthesizerGetStreamData XSpeechToTextBeginHypothesisString XSpeechToTextUpdateHypothesisString XSpeechToTextFinalizeHypothesisString XSpeechToTextCancelHypothesisString XSpeechSynthesizerCreateStreamFromSsml"),
];

/// A slot's function name, for the log ("class slot N" when unknown), by
/// the interface's "class interface" key.
pub fn method_name(key: &str, slot: usize) -> String {
    let class = key.split(' ').next().unwrap_or_default();
    let known = METHODS.iter().find(|(c, _)| *c == key).or_else(|| METHODS.iter().find(|(c, _)| *c == class)).and_then(|(_, m)| m.split(' ').nth(slot.checked_sub(3)?)).filter(|n| *n != "_");
    match known {
        Some(n) => n.to_string(),
        None => format!("{key} slot {slot}"),
    }
}

/// What the runtime answers with: the game's folder and its title, and
/// where local storage is.
struct Title {
    title_id: u32,
    package: String,
    storage: String,
}

static TITLE: OnceLock<Title> = OnceLock::new();

/// Reads the title id and package identity from the game's
/// `MicrosoftGame.config`; `storage` is the path the game is given for its
/// persistent local storage (one the file sink maps under `out/`).
pub fn set_title(game: &std::path::Path, storage: &str) {
    let config = std::fs::read_to_string(game.join("MicrosoftGame.config")).unwrap_or_default();
    let tag = |t: &str| -> Option<String> {
        let a = config.find(&format!("<{t}>"))? + t.len() + 2;
        let b = config[a..].find('<')? + a;
        Some(config[a..b].trim().to_string())
    };
    let attr = |el: &str, at: &str| -> Option<String> {
        let e = config.find(&format!("<{el} "))?;
        let rest = &config[e..];
        let a = rest.find(&format!("{at}=\""))? + at.len() + 2;
        let b = rest[a..].find('"')? + a;
        Some(rest[a..b].to_string())
    };
    let title_id = tag("TitleId").and_then(|t| u32::from_str_radix(&t, 16).ok()).unwrap_or(0);
    let name = attr("Identity", "Name").unwrap_or_default();
    let version = attr("Identity", "Version").unwrap_or_default();
    let package = format!("{name}_{version}_x64__offline");
    let _ = TITLE.set(Title { title_id, package, storage: storage.to_string() });
}

fn title() -> &'static Title {
    TITLE.get_or_init(|| Title { title_id: 0, package: String::new(), storage: "D:\\LocalStorage\\".into() })
}

/// Writes `text` (and its zero) to a `char` buffer of `size`; `used` gets
/// the bytes written. Too small: `HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER)`.
fn write_str(text: &str, size: usize, buf: usize, used: usize) -> i64 {
    let n = text.len() + 1;
    out(used, n);
    if buf == 0 {
        return i64::from(E_POINTER);
    }
    if size < n {
        return i64::from(0x8007_007Au32 as i32);
    }
    // SAFETY: the caller's buffer of `size` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), buf as *mut u8, text.len());
        *(buf as *mut u8).add(text.len()) = 0;
    }
    i64::from(S_OK)
}

fn hr(v: i32) -> i64 {
    i64::from(v)
}

// -------------------------------------------------------------- threading

fn threading() {
    let c = THREADING;
    implement(c, 3, |_, a| hr(xtask::get_status(a.get(0), a.get(1) as u8 != 0)));
    implement(c, 4, |_, a| hr(xtask::get_result_size(a.get(0), a.get(1))));
    implement(c, 5, |_, a| {
        xtask::cancel(a.get(0));
        0
    });
    implement(c, 6, |_, a| hr(xtask::run(a.get(0), a.get(1))));
    // XAsyncBegin(block, context, identity, identityName, provider)
    implement(c, 7, |_, a| hr(xtask::async_begin(a.get(0), a.get(1), a.get(2), a.get(4))));
    // XAsyncBeginAlloc(block, identity, identityName, provider, contextSize, parameterBlockSize, parameterBlock)
    implement(c, 8, |_, a| hr(xtask::async_begin_alloc(a.get(0), a.get(1), a.get(3), a.get(4), a.get(5), a.get(6))));
    implement(c, 9, |_, a| hr(xtask::schedule(a.get(0), a.get(1) as u32)));
    implement(c, 10, |_, a| {
        xtask::complete(a.get(0), a.get(1) as i32, a.get(2));
        0
    });
    implement(c, 11, |_, a| hr(xtask::get_result(a.get(0), a.get(1), a.get(2), a.get(3), a.get(4))));
    implement(c, 12, |_, a| hr(xtask::api::create(a.get(0), a.get(1), a.get(2))));
    implement(c, 13, |_, a| hr(xtask::api::create_composite(a.get(0), a.get(1), a.get(2))));
    implement(c, 14, |_, a| hr(xtask::api::get_port(a.get(0), a.get(1) & 0xFFFF_FFFF, a.get(2))));
    implement(c, 15, |_, a| hr(xtask::api::duplicate(a.get(0), a.get(1))));
    implement(c, 16, |_, a| i64::from(xtask::api::dispatch(a.get(0), a.get(1) & 0xFFFF_FFFF, a.get(2) as u32)));
    implement(c, 17, |_, a| {
        xtask::api::close(a.get(0));
        0
    });
    // XTaskQueueSubmitCallback(queue, port, context, callback)
    implement(c, 18, |_, a| hr(xtask::api::submit(a.get(0), a.get(1) & 0xFFFF_FFFF, 0, a.get(2), a.get(3))));
    // XTaskQueueSubmitDelayedCallback(queue, port, delayMs, context, callback)
    implement(c, 19, |_, a| hr(xtask::api::submit(a.get(0), a.get(1) & 0xFFFF_FFFF, a.get(2) as u32, a.get(3), a.get(4))));
    // XTaskQueueRegisterWaiter(queue, port, waitHandle, context, callback, token)
    implement(c, 20, |_, a| hr(xtask::api::register_waiter(a.get(0), a.get(1) & 0xFFFF_FFFF, a.get(2), a.get(3), a.get(4), a.get(5))));
    implement(c, 21, |_, a| {
        xtask::api::unregister_waiter(a.get(0), a.get(1) as u64);
        0
    });
    implement(c, 22, |_, a| hr(xtask::api::terminate(a.get(0), a.get(1) as u8 != 0, a.get(2), a.get(3))));
    implement(c, 23, |_, a| hr(xtask::api::register_monitor(a.get(0), a.get(1), a.get(2), a.get(3))));
    implement(c, 24, |_, a| {
        xtask::api::unregister_monitor(a.get(0), a.get(1) as u64);
        0
    });
    implement(c, 25, |_, a| i64::from(xtask::api::get_process(a.get(0))));
    implement(c, 26, |_, a| {
        xtask::api::set_process(a.get(0));
        0
    });
    implement(c, 27, |_, _| 0);
    implement(c, 28, |_, a| i64::from(xtask::api::is_empty(a.get(0), a.get(1) & 0xFFFF_FFFF)));
    implement(c, 29, |_, _| 0);
    implement(c, 30, |_, _| 0);
}

// ------------------------------------------------------------------- user

const OFFLINE_XUID: u64 = 0x0009_0000_4C52_5001;
const LOCAL_ID: u64 = 1;
const E_GAMEUSER_DEFERRAL_NOT_AVAILABLE: i32 = 0x8924_5103u32 as i32;
const E_GAMEUSER_NO_TOKEN: i32 = 0x8924_5111u32 as i32;
const E_GAMEUSER_FAILED_TO_RESOLVE: i32 = 0x8924_5107u32 as i32;
static HANDLES: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static NOTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A new handle on the one user (each its own allocation).
fn user_handle() -> usize {
    let h = Box::into_raw(Box::new(LOCAL_ID)) as usize;
    HANDLES.lock().unwrap().push(h);
    h
}

fn gamertag() -> String {
    let t = std::env::var("LARP_GAMERTAG").unwrap_or_else(|_| "Player".into());
    if t.is_empty() || t.len() > 15 || !t.bytes().all(|b| (0x20..0x7F).contains(&b)) {
        "Player".into()
    } else {
        t
    }
}

/// Privileges that need the Xbox network: denied (restricted).
fn network_privilege(p: u32) -> bool {
    matches!(p, 185 | 188 | 189 | 190 | 196 | 198 | 203 | 207 | 208 | 209 | 211 | 220 | 252 | 254 | 255)
}

/// The result of an add: a new user handle.
fn added(block: usize, out_handle: usize) -> i64 {
    let mut token = [0u8; 8];
    let r = xtask::get_result(block, 0, 8, token.as_mut_ptr() as usize, 0);
    if r < 0 {
        out(out_handle, 0usize);
        return hr(r);
    }
    out(out_handle, user_handle());
    if !NOTED.swap(true, Ordering::Relaxed) {
        base::log::line(&format!("XUserAddAsync: local user {} signed in offline", gamertag()));
    }
    0
}

fn user() {
    let c = USER;
    implement(c, 3, |_, a| {
        out(a.get(1), user_handle());
        0
    });
    implement(c, 4, |_, a| {
        let h = a.get(0);
        let mut hs = HANDLES.lock().unwrap();
        if let Some(i) = hs.iter().position(|x| *x == h) {
            hs.swap_remove(i);
            // SAFETY: a handle of ours, closed once.
            drop(unsafe { Box::from_raw(h as *mut u64) });
        }
        0
    });
    implement(c, 5, |_, _| 0);
    implement(c, 6, |_, a| {
        out(a.get(0), 1u32);
        0
    });
    // XUserAddAsync(options, block): always the one user, at once.
    implement(c, 7, |_, a| hr(xtask::begin_native(a.get(1), 0, S_OK, vec![1; 8])));
    implement(c, 8, |_, a| added(a.get(0), a.get(1)));
    implement(c, 9, |_, a| {
        out(a.get(1), LOCAL_ID);
        0
    });
    implement(c, 10, |_, a| {
        out(a.get(1), user_handle());
        0
    });
    implement(c, 11, |_, a| {
        out(a.get(1), OFFLINE_XUID);
        0
    });
    implement(c, 12, |_, a| {
        out(a.get(1), user_handle());
        0
    });
    implement(c, 13, |_, a| {
        out(a.get(1), 0u8);
        0
    });
    implement(c, 14, |_, a| {
        out(a.get(1), 0u32);
        0
    });
    // Gamer pictures, tokens, issue resolution: the Xbox network's.
    implement(c, 16, |_, _| hr(xtask::E_ABORT));
    implement(c, 19, |_, a| {
        out(a.get(1), 3u32);
        0
    });
    // XUserCheckPrivilege(user, options, privilege, bool* has, reason*)
    implement(c, 20, |_, a| {
        let denied = network_privilege(a.get(2) as u32);
        out(a.get(3), u8::from(!denied));
        out(a.get(4), if denied { 2u32 } else { 0u32 });
        0
    });
    implement(c, 21, |_, a| hr(xtask::begin_native(a.get(3), 0, E_GAMEUSER_FAILED_TO_RESOLVE, Vec::new())));
    implement(c, 22, |_, a| hr(xtask::get_status(a.get(0), false)));
    implement(c, 23, |_, _| hr(E_GAMEUSER_NO_TOKEN));
    implement(c, 26, |_, _| hr(E_GAMEUSER_NO_TOKEN));
    implement(c, 29, |_, a| hr(xtask::begin_native(a.get(2), 0, E_GAMEUSER_FAILED_TO_RESOLVE, Vec::new())));
    implement(c, 30, |_, a| hr(xtask::get_status(a.get(0), false)));
    implement(c, 31, |_, a| hr(xtask::begin_native(a.get(2), 0, E_GAMEUSER_FAILED_TO_RESOLVE, Vec::new())));
    implement(c, 32, |_, a| hr(xtask::get_status(a.get(0), false)));
    // XUserRegisterForChangeEvent(queue, context, callback, token*): no
    // change ever comes.
    implement(c, 33, |_, a| {
        static T: AtomicU64 = AtomicU64::new(0x5500_0001);
        out(a.get(3), T.fetch_add(1, Ordering::Relaxed));
        0
    });
    implement(c, 34, |_, _| 1);
    implement(c, 35, |_, _| hr(E_GAMEUSER_DEFERRAL_NOT_AVAILABLE));
    implement(c, 36, |_, _| 0);
    // XUserAddByIdWithUiAsync(id, block) / result
    implement(c, 37, |_, a| hr(xtask::begin_native(a.get(1), 0, S_OK, vec![1; 8])));
    implement(c, 38, |_, a| added(a.get(0), a.get(1)));
    implement(c, 39, |_, _| hr(E_GAMEUSER_NO_TOKEN));
    implement(c, 42, |_, _| 0);
    implement(c, 47, |_, _| 0);
    // XUserGetGamertag(user, component, size, buffer, used)
    implement(USER_GAMERTAG, 3, |_, a| write_str(&gamertag(), a.get(2), a.get(3), a.get(4)));
}

// ---------------------------------------- package, system, storage, title

fn package() {
    let c = PACKAGE;
    implement(c, 3, |_, a| write_str(&title().package, a.get(0), a.get(1), 0));
    implement(c, 4, |_, _| 1);
    implement(c, 11, |_, a| write_str(&std::env::var("LARP_LOCALE").unwrap_or_else(|_| "en-US".into()), a.get(0), a.get(1), 0));
    // XPackageFindChunkAvailability(id, count, selectors, availability*):
    // everything is installed.
    implement(c, 12, |_, a| {
        out(a.get(3), 0u32);
        0
    });
    // Write statistics: nothing counted.
    implement(c, 30, |_, a| {
        if a.get(0) != 0 {
            // SAFETY: XPackageWriteStats (a few 64-bit counters).
            unsafe { std::ptr::write_bytes(a.get(0) as *mut u8, 0, 32) };
        }
        0
    });
}

fn system() {
    let c = SYSTEM;
    implement(c, 3, |_, a| write_str("00000000.00000000.00000000.00000000.00", a.get(0), a.get(1), a.get(2)));
    implement(c, 4, |_, a| write_str("RETAIL", a.get(0), a.get(1), a.get(2)));
    implement(c, 5, |_, a| write_str("4C41525045474E494E4500000000000000000000000000000000000000000000", a.get(0), a.get(1), a.get(2)));
    implement(c, 6, |_, _| 0);
    implement(c, 7, |_, _| 1);
    implement(c, 8, |_, _| 0);
}

fn local_storage() {
    let c = LOCAL_STORAGE;
    implement(c, 3, |_, a| {
        out(a.get(0), title().storage.len() + 1);
        0
    });
    implement(c, 4, |_, a| write_str(&title().storage, a.get(0), a.get(1), a.get(2)));
    implement(c, 5, |_, a| {
        let total = 64u64 << 30;
        if a.get(0) != 0 {
            // SAFETY: XPersistentLocalStorageSpaceInfo: available, total
            // free, used, total.
            unsafe { (a.get(0) as *mut [u64; 4]).write_unaligned([total, total, 0, total]) };
        }
        0
    });
}

fn game_and_display() {
    implement(GAME, 3, |_, a| {
        if a.get(0) == 0 {
            return hr(E_POINTER);
        }
        out(a.get(0), title().title_id);
        0
    });
    // XDisplayTryEnableHdrMode(preference, info*): SDR (the PC present
    // path shows 8-bit images).
    implement(DISPLAY, 4, |_, a| {
        out(a.get(1), [0f32, 0f32, 0f32]);
        2
    });
}

fn networking() {
    // XNetworkingGetConnectivityHint(hint*): initialized, no network.
    implement(NETWORKING, 15, |_, a| {
        if a.get(0) == 0 {
            return hr(E_INVALIDARG);
        }
        let mut h = [0u8; 16];
        h[0..4].copy_from_slice(&1u32.to_le_bytes());
        h[4..8].copy_from_slice(&0u32.to_le_bytes());
        h[12] = 1;
        out(a.get(0), h);
        0
    });
    implement(NETWORKING, 16, |_, a| {
        out(a.get(3), 0x4E45_0001u64);
        0
    });
    implement(NETWORKING, 17, |_, _| 1);
}

/// Registers every slot implemented here.
pub fn register() {
    threading();
    user();
    package();
    system();
    local_storage();
    game_and_display();
    networking();
    super::gamesave::register();
    store();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_by_slot() {
        assert_eq!(method_name(THREADING, 12), "XTaskQueueCreate");
        assert_eq!(method_name(USER, 7), "XUserAddAsync");
        assert_eq!(method_name(USER, 33), "XUserRegisterForChangeEvent");
        assert_eq!(method_name(NETWORKING, 15), "XNetworkingGetConnectivityHint");
        assert!(method_name(DISPLAY, 3).ends_with("slot 3"));
        assert_eq!(method_name(USER_GAMERTAG, 3), "XUserGetGamertag");
        assert_eq!(method_name(&format!("{USER} {USER}"), 3), "XUserDuplicateHandle");
    }

    #[test]
    fn user_add_completes_with_a_handle() {
        register();
        let mut b = xtask::AsyncBlock { queue: 0, context: 0, callback: 0, internal: [0; 32] };
        let block = &mut b as *mut xtask::AsyncBlock as usize;
        assert_eq!(xtask::begin_native(block, 0, S_OK, vec![1; 8]), S_OK);
        assert_eq!(xtask::get_status(block, true), S_OK);
        let mut h = 0usize;
        assert_eq!(added(block, &mut h as *mut usize as usize), 0);
        assert_ne!(h, 0);
    }

    #[test]
    fn strings_report_their_size() {
        let mut buf = [0u8; 4];
        let mut used = 0usize;
        assert!(write_str("RETAIL", 4, buf.as_mut_ptr() as usize, &mut used as *mut usize as usize) < 0);
        assert_eq!(used, 7);
    }
}

// ------------------------------------------------------------------ store

/// `XStoreGameLicense` as this title's runtime lays it out (104 bytes): the
/// SKU id (19 chars), then isActive, isTrialOwnedByThisUser,
/// isDiscLicense, isTrial, the trial seconds left at 0x18, the trial id at
/// 0x1C and the expiration time at 0x60.
fn game_license() -> Vec<u8> {
    let mut l = vec![0u8; 104];
    l[..4].copy_from_slice(b"0010");
    l[0x13] = 1; // active
    l[0x60..0x68].copy_from_slice(&253_402_300_799i64.to_le_bytes()); // never expires
    l
}

/// An async call of ours whose result is a handle.
fn with_handle(block: usize) -> i64 {
    static H: AtomicU64 = AtomicU64::new(0x5700_0010);
    let h = H.fetch_add(0x10, Ordering::Relaxed);
    hr(xtask::begin_native(block, 0, S_OK, h.to_le_bytes().to_vec()))
}

/// License handles for durables (add-ons) start here.
const DURABLE_BASE: u64 = 0x5780_0010;

/// A NUL-terminated string of the caller's (at most 256 bytes), lossy.
fn read_cstr(at: usize) -> String {
    if at < 0x10000 {
        return String::new();
    }
    let mut v = Vec::new();
    for i in 0..256 {
        // SAFETY: the caller's string, read up to its NUL.
        let b = unsafe { *((at + i) as *const u8) };
        if b == 0 {
            break;
        }
        v.push(b);
    }
    String::from_utf8_lossy(&v).into_owned()
}

/// The handle an async call of ours ended with.
fn handle_result(block: usize, out_at: usize) -> i64 {
    let mut h = 0u64;
    let r = xtask::get_result(block, 0, 8, &mut h as *mut u64 as usize, 0);
    out(out_at, if r >= 0 { h } else { 0 });
    hr(r)
}

/// The Store, offline: the game's own license is active (the user's
/// choice), there are no add-ons, products or updates; nothing is bought.
fn store() {
    let c = STORE;
    implement(c, 3, |_, a| {
        out(a.get(1), 0x5710_0000usize);
        0
    });
    implement(c, 4, |_, _| 0);
    // Product queries (each ends with an empty query handle):
    // associated (ctx, kinds, max, block), products (ctx, kinds, ids, n,
    // filters, n, block), entitled (ctx, kinds, max, block), current game
    // (ctx, block), for package (ctx, kinds, id, block), associated for a
    // store id (ctx, id, kinds, max, block).
    implement(c, 5, |_, a| with_handle(a.get(3)));
    implement(c, 7, |_, a| with_handle(a.get(6)));
    implement(c, 9, |_, a| with_handle(a.get(3)));
    implement(c, 11, |_, a| with_handle(a.get(1)));
    implement(c, 13, |_, a| with_handle(a.get(3)));
    implement(c, 77, |_, a| with_handle(a.get(4)));
    for slot in [6, 8, 10, 12, 14, 78] {
        implement(c, slot, |_, a| handle_result(a.get(0), a.get(1)));
    }
    implement(c, 15, |_, _| 0);
    implement(c, 16, |_, _| 0);
    implement(c, 19, |_, _| 0);
    // Licenses: the game's own packages are held. Durables (add-ons bought
    // apart) are not: no add-on package is installed with this game, and a
    // console without them says so; content the game would load for an
    // owned add-on is not on disk. LARP_DURABLES_OWNED=1 says they are.
    implement(c, 20, |_, a| with_handle(a.get(2)));
    implement(c, 21, |_, a| handle_result(a.get(0), a.get(1)));
    implement(c, 22, |_, a| {
        let h = a.get(0) as u64;
        let durable = (DURABLE_BASE..DURABLE_BASE + 0x10_0000).contains(&h);
        i64::from(!durable || std::env::var("LARP_DURABLES_OWNED").is_ok_and(|v| v == "1"))
    });
    implement(c, 23, |_, _| 0);
    implement(c, 71, |_, a| {
        let id = read_cstr(a.get(1));
        base::log::line(&format!("XStoreAcquireLicenseForDurablesAsync: add-on {id:?}: {}", if std::env::var("LARP_DURABLES_OWNED").is_ok_and(|v| v == "1") { "owned (LARP_DURABLES_OWNED)" } else { "not owned (no add-on installed; LARP_DURABLES_OWNED=1 to say owned)" }));
        static H: AtomicU64 = AtomicU64::new(DURABLE_BASE);
        let h = H.fetch_add(0x10, Ordering::Relaxed);
        hr(xtask::begin_native(a.get(2), 0, S_OK, h.to_le_bytes().to_vec()))
    });
    implement(c, 72, |_, a| handle_result(a.get(0), a.get(1)));
    // The game license.
    implement(c, 28, |_, a| {
        base::log::line(&format!("XStoreQueryGameLicenseAsync: the game's license, active (offline)"));
        hr(xtask::begin_native(a.get(1), 0, S_OK, game_license()))
    });
    implement(c, 29, |_, a| hr(xtask::get_result(a.get(0), 0, 104, a.get(1), 0)));
    // Add-on licenses and package updates: none.
    implement(c, 30, |_, a| hr(xtask::begin_native(a.get(1), 0, S_OK, Vec::new())));
    implement(c, 31, |_, a| {
        out(a.get(1), 0u32);
        hr(xtask::get_status(a.get(0), false))
    });
    implement(c, 32, |_, a| hr(xtask::get_status(a.get(0), false)));
    implement(c, 55, |_, a| hr(xtask::begin_native(a.get(1), 0, S_OK, Vec::new())));
    implement(c, 56, |_, a| {
        out(a.get(1), 0u32);
        hr(xtask::get_status(a.get(0), false))
    });
    implement(c, 57, |_, a| hr(xtask::get_status(a.get(0), false)));
    implement(c, 79, |_, a| hr(xtask::begin_native(a.get(3), 0, S_OK, Vec::new())));
    implement(c, 80, |_, a| {
        out(a.get(1), 0u32);
        hr(xtask::get_status(a.get(0), false))
    });
    implement(c, 81, |_, a| hr(xtask::get_status(a.get(0), false)));
    // XStoreQueryPackageIdentifier(storeId, size, buffer): this package.
    implement(c, 65, |_, a| write_str(&title().package, a.get(1), a.get(2), 0));
    // License-change registrations: tokens; no change ever comes.
    implement(c, 66, |_, a| {
        out(a.get(4), 0x5720_0001u64);
        0
    });
    implement(c, 67, |_, _| 0);
    implement(c, 68, |_, a| {
        out(a.get(4), 0x5720_0002u64);
        0
    });
    implement(c, 69, |_, _| 0);
}
