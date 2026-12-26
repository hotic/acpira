use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
  UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationPresentationOptions, UNNotificationRequest,
  UNNotificationResponse, UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

use crate::os::{Log, session_of_request};

/// Whether the process runs from an app bundle: UNUserNotificationCenter aborts the process without one (a `cargo run`)
pub fn bundled() -> bool {
  // SAFETY: documented NSBundle messages on the class looked up just before; nil answers 0 / nil
  unsafe {
    let Some(cls) = AnyClass::get(c"NSBundle") else { return false };
    let main: *mut AnyObject = msg_send![cls, mainBundle];
    let id: *mut AnyObject = msg_send![main, bundleIdentifier];
    !id.is_null()
  }
}

type OnClick = Box<dyn Fn(String) + Send + Sync>;

pub struct DelegateIvars {
  on_click: OnClick,
}

define_class!(
  // The notification center's delegate: a click brings the session up; a notification that arrives while the app is in
  // front still shows (the user is in another window or another session)
  #[unsafe(super(NSObject))]
  #[name = "AcpiraNotificationDelegate"]
  #[ivars = DelegateIvars]
  struct NotificationDelegate;

  unsafe impl NSObjectProtocol for NotificationDelegate {}

  unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
    #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
    fn did_receive(&self, _center: &UNUserNotificationCenter, response: &UNNotificationResponse, completion: &block2::DynBlock<dyn Fn()>) {
      let id = response.notification().request().identifier().to_string();
      if let Some(session) = session_of_request(&id) {
        (self.ivars().on_click)(session.to_owned());
      }
      completion.call(());
    }

    #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
    fn will_present(
      &self,
      _center: &UNUserNotificationCenter,
      _n: &UNNotification,
      completion: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
    ) {
      completion.call((UNNotificationPresentationOptions::Banner
        | UNNotificationPresentationOptions::List
        | UNNotificationPresentationOptions::Sound,));
    }
  }
);

pub struct Notifier {
  center: Retained<UNUserNotificationCenter>,
  _delegate: Retained<NotificationDelegate>,
}

// SAFETY: the center and the delegate are only touched on the main thread (the shell dispatches there)
unsafe impl Send for Notifier {}
// SAFETY: as for Send, every use is on the main thread
unsafe impl Sync for Notifier {}

impl Notifier {
  /// None outside an app bundle. Asks for permission once (the system remembers the answer). Main thread only
  pub fn new(on_click: impl Fn(String) + Send + Sync + 'static, log: Log) -> Option<Notifier> {
    if !bundled() {
      log("notifications: not running from an app bundle, system notifications are off");
      return None;
    }
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let delegate = NotificationDelegate::alloc().set_ivars(DelegateIvars { on_click: Box::new(on_click) });
    // SAFETY: NSObject's init on the freshly allocated delegate whose ivars were just set
    let delegate: Retained<NotificationDelegate> = unsafe { msg_send![super(delegate), init] };
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let l = log.clone();
    let done = block2::RcBlock::new(move |granted: Bool, _err: *mut objc2_foundation::NSError| {
      if !granted.as_bool() {
        l("notifications: permission not granted");
      }
    });
    center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &done);
    Some(Notifier { center, _delegate: delegate })
  }

  /// `session`: clicking brings it up; None for a plain message (a toast with no window open). Main thread only
  pub fn show(&self, title: &str, body: &str, session: Option<&str>) {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(&UNNotificationSound::defaultSound()));
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let id = match session {
      Some(s) => format!("session:{s}:{unique}"),
      None => format!("toast:{unique}"),
    };
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&id), &content, None);
    self.center.addNotificationRequest_withCompletionHandler(&request, None);
  }
}
