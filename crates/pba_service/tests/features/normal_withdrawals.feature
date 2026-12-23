Feature: Normal-account withdrawals
  A normal-account withdrawal returns its id and status. Where the money goes
  is stored with the withdrawal.

  @api
  Scenario: A normal-account withdrawal returns its id and status, and is listed with the account's transactions
    Given a normal account exists for holder "nwd-ada-01"
    And the normal account has balance 5000
    When I withdraw 2000 paisa from the normal account
    Then the withdrawal is "settled"
    And the withdrawal has no destination
    And the normal account's transactions include the withdrawal as "settled"
    And the withdrawal's row names its posted TigerBeetle transfer of 2000 paisa from the normal account
    And the withdrawal's row has no correlation_id and no timeout
    And the normal account balance is 3000

  @api
  Scenario: A normal-account withdrawal stores and returns a bank account destination
    Given a normal account exists for holder "nwd-fay-01"
    And the normal account has balance 5000
    When I withdraw 1000 paisa from the normal account to IFSC "HDFC0009999" account "XXXXXX1234"
    Then the withdrawal is "settled"
    And the withdrawal's destination is IFSC "HDFC0009999" account "XXXXXX1234"

  @api
  Scenario: A normal-account withdrawal with an IFSC and no account number is refused
    Given a normal account exists for holder "nwd-hal-01"
    And the normal account has balance 5000
    When I attempt to withdraw 1000 paisa from the normal account to IFSC "HDFC0009999" account ""
    Then the withdrawal fails with "Validation"
    And the error message contains "destination_account_masked"
    And the normal account balance is 5000

  @api
  Scenario Outline: A normal-account withdrawal of 0 paisa is refused <how>
    Given a normal account exists for holder "nwd-sam-01"
    And the normal account has balance 5000
    When I attempt to <ask> 0 paisa from the normal account
    Then the withdrawal fails with "Validation"
    And the error message contains "amount must be positive"
    And the normal account available balance is 5000

    Examples:
      | how       | ask                      |
      | at once   | withdraw                 |

  @api
  Scenario: A replayed normal-account withdrawal returns the same withdrawal
    Given a normal account exists for holder "nwd-kit-01"
    And the normal account has balance 5000
    When I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-kit-1"
    And I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-kit-1"
    Then the replay returned the same withdrawal
    And the normal account balance is 4000

  @api
  Scenario: A replayed normal-account withdrawal returns the first withdrawal after the account is frozen
    Given a normal account exists for holder "nwd-yul-01"
    And the normal account has balance 5000
    When I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-yul-1"
    And I set the normal account status to "frozen"
    And I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-yul-1"
    Then the replay returned the same withdrawal
    And the withdrawal is "settled"
    And the normal account balance is 4000

  @api
  Scenario: A normal-account withdrawal with a used idempotency key and a different amount is refused
    Given a normal account exists for holder "nwd-lou-01"
    And the normal account has balance 5000
    When I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-lou-1"
    And I withdraw 2000 paisa from the normal account with idempotency key "nwd-key-lou-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "amount differs"
    And the normal account balance is 4000

  @api
  Scenario: A normal-account withdrawal with an idempotency key a deposit used is refused
    Given a normal account exists for holder "nwd-max-01"
    And the normal account has balance 5000
    When I deposit 1000 paisa to the normal account with idempotency key "nwd-key-max-1"
    And I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-max-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "operation differs"
    And the normal account balance is 6000

  # The service has 10 database connections; 20 requests queue for them and
  # for the key's unique index. The account holds less than two withdrawals,
  # so a request that checks what is available after the first one's
  # transfer landed fails the balance check, looks its key up again and
  # replays too.
  @api
  Scenario: More concurrent same-key normal-account withdrawals than database connections make one withdrawal
    Given a normal account exists for holder "nwd-ray-01"
    And the normal account has balance 5000
    When 20 concurrent withdrawals of 3000 paisa from the normal account with idempotency key "nwd-key-ray-1" are attempted
    Then all concurrent withdrawals return one withdrawal
    And the normal account balance is 2000
