//! Explicit tags with attributes: console commands keyed by their `command` attribute
//! (`#[autowire_locator("blog.command", index_by = "command")]`), and a service
//! subscriber: a locator over an explicit list of service types.

use crate::blog::Blog;
use crate::mailer::Mailer;
use std::any::Any;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use weld::{service, tag, ServiceLocator};

pub trait Command: Send + Sync {
    fn run(&self, arg: &str) -> String;
}

/// How many `ListCommand`s were built (shows that the locator is lazy).
pub static LIST_COMMANDS_BUILT: AtomicUsize = AtomicUsize::new(0);

pub struct PublishCommand {
    blog: Arc<Blog>,
}

#[service]
#[tag("blog.command", command = "blog:publish")]
impl PublishCommand {
    pub fn new(blog: Arc<Blog>) -> Self {
        PublishCommand { blog }
    }
}

impl Command for PublishCommand {
    fn run(&self, arg: &str) -> String {
        let (post, _) = self.blog.publish(arg);
        format!("published #{}", post.id)
    }
}

pub struct ListCommand {
    blog: Arc<Blog>,
}

#[service]
#[tag("blog.command", command = "blog:list")]
impl ListCommand {
    pub fn new(blog: Arc<Blog>) -> Self {
        LIST_COMMANDS_BUILT.fetch_add(1, Ordering::SeqCst);
        ListCommand { blog }
    }
}

impl Command for ListCommand {
    fn run(&self, _arg: &str) -> String {
        self.blog
            .posts()
            .iter()
            .map(|p| p.title.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

pub struct Console {
    commands: ServiceLocator<dyn Command>,
}

#[service]
impl Console {
    pub fn new(
        #[autowire_locator("blog.command", index_by = "command")] commands: ServiceLocator<
            dyn Command,
        >,
    ) -> Self {
        Console { commands }
    }

    pub fn run(&self, name: &str, arg: &str) -> Result<String, String> {
        match self.commands.get(name) {
            Some(cmd) => Ok(cmd.run(arg)),
            None => Err(format!(
                "Command \"{name}\" is not defined. Available: {:?}",
                self.commands.keys().collect::<Vec<_>>()
            )),
        }
    }
}

/// Symfony's `ServiceSubscriberInterface`: the services it may need, fetched lazily.
pub struct Dashboard {
    services: ServiceLocator<dyn Any + Send + Sync>,
}

#[service]
impl Dashboard {
    pub fn new(
        #[autowire_locator(Mailer, Blog)] services: ServiceLocator<dyn Any + Send + Sync>,
    ) -> Self {
        Dashboard { services }
    }

    pub fn summary(&self) -> String {
        let blog = self
            .services
            .get_as::<Blog>("blog::blog::Blog")
            .expect("subscribed");
        let mailer = self
            .services
            .get_as::<Mailer>("blog::mailer::Mailer")
            .expect("subscribed");
        let receipt = mailer.notify_admin("dashboard opened");
        format!("{} posts; {receipt}", blog.posts().len())
    }
}
