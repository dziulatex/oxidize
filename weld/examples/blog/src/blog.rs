//! The application service, depending on a trait, a concrete service and a unit service.

use crate::clock::SystemClock;
use crate::mailer::Mailer;
use crate::repository::{Post, PostRepository};
use std::sync::Arc;
use weld::service;

pub struct Blog {
    posts: Arc<dyn PostRepository>,
    mailer: Arc<Mailer>,
    clock: Arc<SystemClock>,
}

#[service]
impl Blog {
    pub fn new(
        posts: Arc<dyn PostRepository>,
        mailer: Arc<Mailer>,
        clock: Arc<SystemClock>,
    ) -> Self {
        Blog {
            posts,
            mailer,
            clock,
        }
    }

    /// Stores a post and tells the admin; returns the post and the delivery receipt.
    pub fn publish(&self, title: &str) -> (Post, String) {
        let post = self.posts.save(title, self.clock.now());
        let receipt = self
            .mailer
            .notify_admin(&format!("published \"{}\"", post.title));
        (post, receipt)
    }

    pub fn posts(&self) -> Vec<Post> {
        self.posts.all()
    }
}
