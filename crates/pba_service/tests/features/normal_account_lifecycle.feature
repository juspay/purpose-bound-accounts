Feature: Normal account lifecycle

  Scenario: Create a normal account with no origin bank
    When I create a normal account for holder "alice"
    Then the response is successful
    And the normal account holder_id is "alice"

  Scenario: Create a normal account with an origin bank
    When I create a normal account for holder "bob" with origin "HDFC0001234" and account "1111111111"
    Then the response is successful
    And the normal account origin_ifsc is "HDFC0001234"

  Scenario: Deposit to normal account credits the balance
    Given a normal account exists for holder "dan"
    When I deposit 5000 paisa to the normal account
    Then the deposit is successful
    And the normal account balance is 5000

  Scenario: Pending deposit + post lifecycle
    Given a normal account exists for holder "ed"
    When I create a pending deposit of 7500 paisa to the normal account with timeout 120
    Then the deposit status is "pending"
    When I post the normal account deposit
    Then the deposit status is "posted"
    And the normal account balance is 7500

  Scenario: Pending deposit + void
    Given a normal account exists for holder "fay"
    When I create a pending deposit of 9000 paisa to the normal account with timeout 120
    And I void the normal account deposit
    Then the deposit status is "voided"
    And the normal account balance is 0

  Scenario: Withdraw from normal account
    Given a normal account exists for holder "gus"
    And the normal account has balance 4000
    When I withdraw 2500 paisa from the normal account
    Then the withdrawal is successful
    And the normal account balance is 1500

  Scenario: Withdraw rejected when insufficient
    Given a normal account exists for holder "han"
    And the normal account has balance 100
    When I withdraw 500 paisa from the normal account
    Then the withdrawal fails with "InsufficientFunds"
    And the normal account balance is 100

  Scenario: Frozen normal account rejects deposits
    Given a normal account exists for holder "ira"
    When I freeze the normal account
    And I deposit 1000 paisa to the normal account
    Then the deposit fails with "AccountNotActive"

  Scenario: Frozen normal account rejects withdrawals
    Given a normal account exists for holder "joy"
    And the normal account has balance 5000
    When I freeze the normal account
    And I withdraw 1000 paisa from the normal account
    Then the withdrawal fails with "AccountNotActive"

  Scenario: Idempotency replay on deposit
    Given a normal account exists for holder "ken"
    When I deposit 1000 paisa to the normal account with idempotency key "k1"
    And I retry the same deposit with idempotency key "k1"
    Then both deposits return the same id
    And the normal account balance is 1000

  @api
  Scenario: A withdrawal over the available balance is refused with the available amount
    Given a normal account exists for holder "av-dan-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "av-dan-01" with origin IFSC "HDFC0095004" and account number "9095004001"
    When I initiate a pending transfer of 4000 paisa from the normal account to the PB account
    And I withdraw 2000 paisa from the normal account
    Then the withdrawal fails with "InsufficientFunds"
    And the error message contains "available 1000"
    And the normal account balance is 5000

  @api
  Scenario: A pending transfer out lowers the normal account's available balance
    Given a normal account exists for holder "av-cat-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "av-cat-01" with origin IFSC "HDFC0095003" and account number "9095003001"
    When I initiate a pending transfer of 2000 paisa from the normal account to the PB account
    Then the normal account balance is 5000
    And the normal account pending debits are 2000
    And the normal account available balance is 3000

  # Idempotent create. A key is unique across normal accounts; the PG row is
  # written before the TigerBeetle account.

  @api
  Scenario: Creating a normal account twice with one idempotency key returns the same account
    When I create a normal account for holder "na-key-ann-01" labelled "savings" with idempotency key "na-key-ann-1"
    And I create a normal account for holder "na-key-ann-01" labelled "savings" with idempotency key "na-key-ann-1"
    Then the normal account create returned the same account
    And the normal account label is "savings"

  @api
  Scenario: A normal account create with a used idempotency key and a different holder is refused
    When I create a normal account for holder "na-key-ben-01" with idempotency key "na-key-ben-1"
    And I create a normal account for holder "na-key-ben-02" with idempotency key "na-key-ben-1"
    Then the operation fails with "IdempotencyKeyConflict"
    And the error message contains "holder_id differs"

  @api
  Scenario: A normal account create with a used idempotency key and a different label is refused
    When I create a normal account for holder "na-key-cat-01" labelled "savings" with idempotency key "na-key-cat-1"
    And I create a normal account for holder "na-key-cat-01" labelled "household" with idempotency key "na-key-cat-1"
    Then the operation fails with "IdempotencyKeyConflict"
    And the error message contains "label differs"

  @api
  Scenario: A normal account whose create stopped before TigerBeetle is completed by a retry with the same key
    Given a normal account row for holder "na-key-dan-01" with idempotency key "na-key-dan-1" exists only in the database
    When I create a normal account for holder "na-key-dan-01" with idempotency key "na-key-dan-1"
    Then the normal account create returned the same account
    And TigerBeetle has the normal account open
    When I deposit 1000 paisa to the normal account
    Then the normal account balance is 1000

  # A closed account is returned as it is: its TigerBeetle account is closed
  # too, and isn't created again.
  @api
  Scenario: Replaying the create of a normal account closed since returns it closed
    When I create a normal account for holder "na-key-gil-01" with idempotency key "na-key-gil-1"
    And I set the normal account status to "closed"
    And I create a normal account for holder "na-key-gil-01" with idempotency key "na-key-gil-1"
    Then the normal account create returned the same account
    And the normal account create returned status "closed"

  # The service has 10 database connections; 20 requests queue for them and
  # for the key's unique index. Every request but the one whose insert lands
  # replays that account.
  @api
  Scenario: More concurrent same-key normal account creates than database connections make one normal account
    When 20 concurrent normal account creates for holder "na-key-eli-01" with idempotency key "na-key-eli-1" are attempted
    Then all concurrent normal account creates return one account
    And TigerBeetle has the normal account open
    When I deposit 1000 paisa to the normal account
    Then the normal account balance is 1000

  # Listing by holder. The steps scope each holder to the scenario run, so a
  # list sees only the accounts this scenario made.

  @api
  Scenario: Listing normal accounts by holder returns only that holder's accounts
    Given 2 normal accounts exist for holder "na-list-fay-01"
    And 1 normal account exists for holder "na-list-fay-02"
    When I list the normal accounts of holder "na-list-fay-01"
    Then the list shows 2 accounts of 2
    And every listed account belongs to holder "na-list-fay-01"

  @api
  Scenario: Normal accounts of a holder are listed a page at a time
    Given 3 normal accounts exist for holder "na-list-gus-01"
    When I list the normal accounts of holder "na-list-gus-01" with offset 0 and limit 2
    Then the list shows 2 accounts of 3
    When I list the normal accounts of holder "na-list-gus-01" with offset 2 and limit 2
    Then the list shows 1 account of 3
