//! App passwords and two-factor sign-in, on an account of their own: with
//! two-factor on, its password stops working for everyone else.

use super::*;
use kastell_core::totp::{Secret, now};

async fn sign_in(server: &Server, email: &str) -> kastell_core::Result<(Kastell, kastell_core::account::Account)> {
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let address = EmailAddress::parse(email).unwrap();
    let account = kastell
        .add_password_account(address, server.session_url.clone(), email.to_owned(), server.password.clone())
        .await?;
    Ok((kastell, account))
}

#[tokio::test]
async fn manages_app_passwords_and_two_factor_sign_in() {
    let Some(server) = server() else { return };
    let Ok(email) = std::env::var("KASTELL_TEST_GUARD_EMAIL") else { return };
    let (kastell, account) = sign_in(&server, &email).await.unwrap();
    assert!(kastell.supports_account_security(&account).await.unwrap());
    assert!(!kastell.two_factor_enabled(&account).await.unwrap());

    // An app password for another program: its secret shows once.
    let created = kastell.create_app_password(&account, "Thunderbird", None).await.unwrap();
    assert!(!created.secret.is_empty());
    let listed = kastell.app_passwords(&account).await.unwrap();
    assert!(listed.iter().any(|p| p.id == created.password.id && p.description == "Thunderbird"));
    kastell.delete_app_password(&account, &created.password.id).await.unwrap();
    assert!(kastell.app_passwords(&account).await.unwrap().iter().all(|p| p.id != created.password.id));

    // Two-factor: a wrong code or password changes nothing.
    let secret = Secret::generate();
    let wrong_code = format!("{:06}", (secret.code_at(now()).parse::<u32>().unwrap() + 1) % 1_000_000);
    let refused = kastell.enable_two_factor(&account, &server.password, &secret, &wrong_code, "Test").await;
    assert!(matches!(refused, Err(Error::InvalidCode)));
    let wrong_password = format!("{}-falsch", server.password);
    let code = secret.code_at(now());
    let refused = kastell.enable_two_factor(&account, &wrong_password, &secret, &code, "Test").await;
    assert!(matches!(refused, Err(Error::Unauthorized)));
    assert!(kastell.app_passwords(&account).await.unwrap().is_empty());

    // On: Kastell moves to an app password of its own and keeps working,
    // while the password alone is refused.
    let account = kastell.enable_two_factor(&account, &server.password, &secret, &code, "Kastell Test").await.unwrap();
    let own = account.app_password_id.clone().expect("Kastell signs in with an app password");
    assert!(kastell.two_factor_enabled(&account).await.unwrap());
    assert!(kastell.app_passwords(&account).await.unwrap().iter().any(|p| p.id == own));
    assert!(kastell.delete_app_password(&account, &own).await.is_err(), "Kastell's own stays");
    assert!(matches!(sign_in(&server, &email).await, Err(Error::SecondFactorRequired)));

    // Off again, with a current code.
    assert!(kastell.disable_two_factor(&account, &server.password, &wrong_code).await.is_err());
    kastell.disable_two_factor(&account, &server.password, &secret.code_at(now() + 30)).await.unwrap();
    assert!(!kastell.two_factor_enabled(&account).await.unwrap());
    let (other, other_account) = sign_in(&server, &email).await.expect("the password works again");
    other.delete_app_password(&other_account, &own).await.unwrap();
}
