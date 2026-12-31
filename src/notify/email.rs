use async_trait::async_trait;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Attachment, Mailbox, MultiPart, SinglePart, header::ContentType},
};

use super::{Message as Notice, Notifier};

pub struct Email {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl Email {
    pub fn new(smtp_url: &str, from: &str) -> anyhow::Result<Self> {
        Ok(Self {
            transport: AsyncSmtpTransport::<Tokio1Executor>::from_url(smtp_url)?.build(),
            from: from.parse()?,
        })
    }
}

#[async_trait]
impl Notifier for Email {
    async fn send(&self, address: &str, msg: &Notice) -> anyhow::Result<()> {
        let mail =
            Message::builder().from(self.from.clone()).to(address.parse()?).subject(msg.subject.as_str());
        let mail = match &msg.image {
            None => mail.header(ContentType::TEXT_PLAIN).body(msg.body.clone())?,
            Some(png) => mail.multipart(
                MultiPart::mixed().singlepart(SinglePart::plain(msg.body.clone())).singlepart(
                    Attachment::new("wattmarea.png".into()).body(png.clone(), "image/png".parse()?),
                ),
            )?,
        };
        self.transport.send(mail).await?;
        Ok(())
    }
}
