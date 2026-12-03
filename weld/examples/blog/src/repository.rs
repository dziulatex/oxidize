//! A trait with a single implementor: autowired without any alias.

use std::sync::Mutex;
use weld::service;

#[derive(Debug, Clone, PartialEq)]
pub struct Post {
    pub id: u64,
    pub title: String,
    pub published_at: u64,
}

pub trait PostRepository: Send + Sync {
    fn save(&self, title: &str, published_at: u64) -> Post;
    fn all(&self) -> Vec<Post>;
}

#[service]
#[derive(Default)]
pub struct InMemoryPostRepository {
    posts: Mutex<Vec<Post>>,
}

impl PostRepository for InMemoryPostRepository {
    fn save(&self, title: &str, published_at: u64) -> Post {
        let mut posts = self.posts.lock().unwrap();
        let post = Post {
            id: posts.len() as u64 + 1,
            title: title.to_owned(),
            published_at,
        };
        posts.push(post.clone());
        post
    }

    fn all(&self) -> Vec<Post> {
        self.posts.lock().unwrap().clone()
    }
}
