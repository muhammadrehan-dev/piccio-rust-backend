use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    models::{DeviceKeyBundleDto, OneTimePreKeyDto, SignedPreKeyDto},
};

pub async fn upload_key_bundle(
    db: &PgPool,
    user_id: Uuid,
    device_id: Uuid,
    registration_id: i32,
    identity_key: &str,
    signed_prekey: &SignedPreKeyDto,
    one_time_prekeys: &[OneTimePreKeyDto],
) -> AppResult<()> {
    let mut tx = db.begin().await?;

    sqlx::query(
        r#"
        INSERT INTO identity_keys (device_id, user_id, registration_id, identity_key, updated_at)
        VALUES ($1, $2, $3, $4, now())
        ON CONFLICT (device_id)
        DO UPDATE SET registration_id = EXCLUDED.registration_id,
                      identity_key = EXCLUDED.identity_key,
                      updated_at = now()
        "#,
    )
    .bind(device_id)
    .bind(user_id)
    .bind(registration_id)
    .bind(identity_key)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO signed_prekeys (device_id, key_id, public_key, signature, updated_at)
        VALUES ($1, $2, $3, $4, now())
        ON CONFLICT (device_id)
        DO UPDATE SET key_id = EXCLUDED.key_id,
                      public_key = EXCLUDED.public_key,
                      signature = EXCLUDED.signature,
                      updated_at = now()
        "#,
    )
    .bind(device_id)
    .bind(signed_prekey.key_id)
    .bind(&signed_prekey.public_key)
    .bind(&signed_prekey.signature)
    .execute(&mut *tx)
    .await?;

    for opk in one_time_prekeys {
        sqlx::query(
            r#"
            INSERT INTO one_time_prekeys (device_id, key_id, public_key)
            VALUES ($1, $2, $3)
            ON CONFLICT (device_id, key_id) DO NOTHING
            "#,
        )
        .bind(device_id)
        .bind(opk.key_id)
        .bind(&opk.public_key)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

pub async fn fetch_user_bundles(
    db: &PgPool,
    target_user_id: Uuid,
) -> AppResult<Vec<DeviceKeyBundleDto>> {
    let mut tx = db.begin().await?;

    #[derive(sqlx::FromRow)]
    struct DeviceBaseRow {
        device_id: Uuid,
        registration_id: i32,
        identity_key: String,
        spk_key_id: i32,
        spk_public_key: String,
        spk_signature: String,
    }

    let rows = sqlx::query_as::<_, DeviceBaseRow>(
        r#"
        SELECT
            ik.device_id,
            ik.registration_id,
            ik.identity_key,
            spk.key_id AS spk_key_id,
            spk.public_key AS spk_public_key,
            spk.signature AS spk_signature
        FROM identity_keys ik
        JOIN signed_prekeys spk ON spk.device_id = ik.device_id
        WHERE ik.user_id = $1
        "#,
    )
    .bind(target_user_id)
    .fetch_all(&mut *tx)
    .await?;

    if rows.is_empty() {
        return Err(AppError::NotFound(
            "No E2EE key bundles found for user".to_string(),
        ));
    }

    #[derive(sqlx::FromRow)]
    struct PoppedOpkRow {
        key_id: i32,
        public_key: String,
    }

    let mut bundles = Vec::with_capacity(rows.len());
    for row in rows {
        let opk = sqlx::query_as::<_, PoppedOpkRow>(
            r#"
            DELETE FROM one_time_prekeys
            WHERE id = (
                SELECT id FROM one_time_prekeys
                WHERE device_id = $1
                ORDER BY id ASC
                FOR UPDATE SKIP LOCKED
                LIMIT 1
            )
            RETURNING key_id, public_key
            "#,
        )
        .bind(row.device_id)
        .fetch_optional(&mut *tx)
        .await?;

        bundles.push(DeviceKeyBundleDto {
            device_id: row.device_id,
            registration_id: row.registration_id,
            identity_key: row.identity_key,
            signed_prekey: SignedPreKeyDto {
                key_id: row.spk_key_id,
                public_key: row.spk_public_key,
                signature: row.spk_signature,
            },
            one_time_prekey: opk.map(|o| OneTimePreKeyDto {
                key_id: o.key_id,
                public_key: o.public_key,
            }),
        });
    }

    tx.commit().await?;
    Ok(bundles)
}

pub async fn count_one_time_prekeys(db: &PgPool, device_id: Uuid) -> AppResult<i64> {
    let count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM one_time_prekeys WHERE device_id = $1")
            .bind(device_id)
            .fetch_one(db)
            .await?;
    Ok(count.0)
}

pub async fn add_one_time_prekeys(
    db: &PgPool,
    device_id: Uuid,
    opks: &[OneTimePreKeyDto],
) -> AppResult<()> {
    let mut tx = db.begin().await?;
    for opk in opks {
        sqlx::query(
            r#"
            INSERT INTO one_time_prekeys (device_id, key_id, public_key)
            VALUES ($1, $2, $3)
            ON CONFLICT (device_id, key_id) DO NOTHING
            "#,
        )
        .bind(device_id)
        .bind(opk.key_id)
        .bind(&opk.public_key)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}
