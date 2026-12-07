use super::super::MetadataClient;
use super::*;

// 64 maximum-sized signed receipts plus wrapper; existing metadata methods keep
// their original 32KiB bound. No request can exceed the service's 4096 byte limit.
const GROUP_RESPONSE_LIMIT: usize = 256 * 1024;
fn path(scope: &GroupScope, author: &GroupAuthor, resource: &str) -> String {
    format!(
        "/api/agents/{}/groups/{}/{}",
        author.agent, scope.room, resource
    )
}
impl MetadataClient {
    async fn group_get<T: serde::de::DeserializeOwned>(
        &self,
        access: &AccountAccess<'_>,
        read: &GroupRead<'_>,
        resource: &str,
        query: &str,
    ) -> R<T> {
        access.check(&self.config, false)?;
        read.validate(access)?;
        let mut path = path(read.scope, read.author, resource);
        if !query.is_empty() {
            path.push('?');
            path.push_str(query);
        }
        self.request_with(
            access,
            &path,
            None,
            read.headers(resource, query)?,
            GROUP_RESPONSE_LIMIT,
        )
        .await
    }
    async fn group_post<T: serde::de::DeserializeOwned>(
        &self,
        access: &AccountAccess<'_>,
        scope: &GroupScope,
        author: &GroupAuthor,
        resource: &str,
        bytes: &[u8],
    ) -> R<T> {
        self.request_with(
            access,
            &path(scope, author, resource),
            Some(bytes),
            reqwest::header::HeaderMap::new(),
            GROUP_RESPONSE_LIMIT,
        )
        .await
    }
    /// HTTPS provenance only. Caller must persist/confirm this key before passing
    /// it as expected_key. Later reads must use matches_pin, never replace the pin.
    pub async fn submit_group_presence(
        &self,
        access: &AccountAccess<'_>,
        scope: &GroupScope,
        author: &GroupAuthor,
        exact_body: &[u8],
    ) -> R<GroupPresence> {
        access.check(&self.config, true)?;
        author.check(access, scope)?;
        let p: GroupPresence = decode(exact_body)?;
        p.verify(scope, author)?;
        let r: GroupPresence = self
            .group_post(access, scope, author, "presence", exact_body)
            .await?;
        r.verify(scope, author)?;
        if r != p {
            return Err(E::Integrity);
        }
        Ok(r)
    }
    /// HTTPS provenance only. Callers verify each device signature against a key
    /// derived from the signed group intent log, never from this response.
    pub async fn group_presence(
        &self,
        access: &AccountAccess<'_>,
        read: &GroupRead<'_>,
    ) -> R<GroupPresences> {
        let r: GroupPresences = self.group_get(access, read, "presence", "").await?;
        r.validate()?;
        Ok(r)
    }
    pub async fn group_key(&self, access: &AccountAccess<'_>, read: &GroupRead<'_>) -> R<GroupKey> {
        let k: GroupKey = self.group_get(access, read, "key", "").await?;
        k.validate(read.scope)?;
        Ok(k)
    }
    /// The invite target cannot GET /key; acquire only its key descriptor through
    /// the fixed HTTPS limited-invitation endpoint. No invitation trust is implied.
    pub async fn group_invitation_key(
        &self,
        access: &AccountAccess<'_>,
        read: &GroupRead<'_>,
        invite_id: &str,
    ) -> R<GroupKey> {
        uuid(invite_id)?;
        let r: GroupInvitation = self
            .group_get(access, read, &format!("invitations/{invite_id}"), "")
            .await?;
        r.binding(read.scope, invite_id)?;
        Ok(r.key)
    }
    pub async fn create_group(
        &self,
        access: &AccountAccess<'_>,
        scope: &GroupScope,
        author: &GroupAuthor,
        exact_body: &[u8],
    ) -> R<UnverifiedGroupCreate> {
        access.check(&self.config, true)?;
        author.check(access, scope)?;
        let p: GroupIntent = decode(exact_body)?;
        p.verify(scope, author)?;
        if !matches!(p.action, GroupAction::Create { .. }) {
            return Err(E::InvalidRequest);
        }
        let r: GroupAuthorization = self
            .group_post(access, scope, author, "intents", exact_body)
            .await?;
        r.echo(scope, author, &p)?;
        if r.version != 1 || r.at_seq != 0 {
            return Err(E::Integrity);
        }
        Ok(UnverifiedGroupCreate(r))
    }
    pub async fn submit_group_intent(
        &self,
        access: &AccountAccess<'_>,
        scope: &GroupScope,
        author: &GroupAuthor,
        expected_key: &GroupKey,
        exact_body: &[u8],
    ) -> R<GroupAuthorization> {
        access.check(&self.config, true)?;
        author.check(access, scope)?;
        expected_key.validate(scope)?;
        let p: GroupIntent = decode(exact_body)?;
        p.verify(scope, author)?;
        let r: GroupAuthorization = self
            .group_post(access, scope, author, "intents", exact_body)
            .await?;
        r.echo(scope, author, &p)?;
        r.verify(scope, expected_key)?;
        Ok(r)
    }
    pub async fn submit_group_candidate(
        &self,
        access: &AccountAccess<'_>,
        scope: &GroupScope,
        author: &GroupAuthor,
        expected_key: &GroupKey,
        exact_body: &[u8],
    ) -> R<GroupReceipt> {
        access.check(&self.config, true)?;
        author.check(access, scope)?;
        expected_key.validate(scope)?;
        let p: GroupCandidate = decode(exact_body)?;
        p.verify(scope, author)?;
        let r: GroupReceipt = self
            .group_post(access, scope, author, "candidates", exact_body)
            .await?;
        r.verify(scope, expected_key, author)?;
        if r.candidate != p {
            return Err(E::Integrity);
        }
        Ok(r)
    }
    /// Exact unknown-result lookup uses the persisted original, not just its ID.
    pub async fn group_candidate(
        &self,
        access: &AccountAccess<'_>,
        read: &GroupRead<'_>,
        expected_key: &GroupKey,
        author: &GroupAuthor,
        exact_body: &[u8],
    ) -> R<GroupReceipt> {
        expected_key.validate(read.scope)?;
        let p: GroupCandidate = decode(exact_body)?;
        p.verify(read.scope, author)?;
        let query = format!("device={}&operation_id={}", p.author_device, p.operation_id);
        let r: GroupReceipt = self.group_get(access, read, "candidates", &query).await?;
        r.verify(read.scope, expected_key, author)?;
        if r.candidate != p {
            return Err(E::Integrity);
        }
        Ok(r)
    }
    /// HTTPS-checked public membership projection; not a signed authorization log.
    pub async fn group_members(
        &self,
        access: &AccountAccess<'_>,
        read: &GroupRead<'_>,
        after: Option<&str>,
    ) -> R<GroupMembers> {
        if let Some(id) = after {
            uuid(id)?;
        }
        let query = after.map(|id| format!("after={id}")).unwrap_or_default();
        let r: GroupMembers = self.group_get(access, read, "members", &query).await?;
        r.validate(after)?;
        Ok(r)
    }
    pub async fn group_intents(
        &self,
        access: &AccountAccess<'_>,
        read: &GroupRead<'_>,
        expected_key: &GroupKey,
        after: u64,
    ) -> R<GroupIntents> {
        uint(after)?;
        expected_key.validate(read.scope)?;
        let r: GroupIntents = self
            .group_get(access, read, "intents", &format!("after={after}"))
            .await?;
        r.verify(read.scope, expected_key, after)?;
        Ok(r)
    }
    pub async fn group_candidates(
        &self,
        access: &AccountAccess<'_>,
        read: &GroupRead<'_>,
        expected_key: &GroupKey,
        after: &GroupLogHead,
        authorization_ref: u64,
        authors: &[GroupAuthor],
    ) -> R<GroupCandidates> {
        after.validate()?;
        positive(authorization_ref)?;
        expected_key.validate(read.scope)?;
        // Lexicographic key order, exactly URLSearchParams.sort() for these fields.
        let query = format!("after={}&authorization_ref={authorization_ref}", after.seq);
        let r: GroupCandidates = self.group_get(access, read, "candidates", &query).await?;
        r.verify(read.scope, expected_key, after, authorization_ref, authors)?;
        Ok(r)
    }
    pub async fn group_invitation(
        &self,
        access: &AccountAccess<'_>,
        read: &GroupRead<'_>,
        expected_key: &GroupKey,
        invite_id: &str,
        after: u64,
        authors: &[GroupAuthor],
    ) -> R<GroupInvitation> {
        uuid(invite_id)?;
        uint(after)?;
        expected_key.validate(read.scope)?;
        let r: GroupInvitation = self
            .group_get(
                access,
                read,
                &format!("invitations/{invite_id}"),
                &format!("after={after}"),
            )
            .await?;
        r.verify(read.scope, expected_key, invite_id, after, authors)?;
        Ok(r)
    }
}
