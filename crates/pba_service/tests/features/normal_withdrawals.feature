Feature: Normal-account withdrawals
  A normal account can withdraw at once or behind a hold. A hold reserves the
  money until it is posted (the payout succeeded) or voided (it failed); a
  hold that is neither expires and is voided. Where the money goes is stored
  with the withdrawal.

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
  Scenario: A pending normal-account withdrawal holds the money until it is posted
    Given a normal account exists for holder "nwd-ben-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 2000 paisa from the normal account
    Then the withdrawal is "pending"
    And the normal account balance is 5000
    And the normal account pending debits are 2000
    And the normal account available balance is 3000
    When I post the normal withdrawal
    Then the withdrawal is "settled"
    And the normal account balance is 3000
    And the normal account pending debits are 0
    And the normal account available balance is 3000
    When I post the normal withdrawal
    Then the withdrawal is "settled"
    When I attempt to void the normal withdrawal
    Then the withdrawal fails with "TransactionNotPending"

  @api
  Scenario: A voided pending normal-account withdrawal gives the money back
    Given a normal account exists for holder "nwd-cat-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 2000 paisa from the normal account
    And I void the normal withdrawal
    Then the withdrawal is "voided"
    And the normal account balance is 5000
    And the normal account available balance is 5000
    When I void the normal withdrawal
    Then the withdrawal is "voided"
    When I attempt to post the normal withdrawal
    Then the withdrawal fails with "TransactionNotPending"

  @api
  Scenario: A pending normal-account withdrawal that times out is voided
    Given a normal account exists for holder "nwd-dan-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 2000 paisa from the normal account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I attempt to post the normal withdrawal
    Then the withdrawal fails with "TransactionNotPending"
    When I void the normal withdrawal
    Then the withdrawal is "voided"
    And the normal account available balance is 5000

  @api
  Scenario: The timeout poller records a normal-account withdrawal TigerBeetle posted as settled
    Given a normal account exists for holder "nwd-eve-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 2000 paisa from the normal account
    And I post the normal withdrawal
    And the withdrawal hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the withdrawal hold has 1 row, all "settled"
    And the normal account balance is 3000

  # TigerBeetle expires a hold on its own. Until the poller records the
  # expiry the row says pending, and a post or void learns of it from
  # TigerBeetle.
  @api
  Scenario: Posting a normal-account withdrawal hold TigerBeetle expired before the poller is refused
    Given a normal account exists for holder "nwd-tia-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 2000 paisa from the normal account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And the poller has not yet recorded the expiry of the withdrawal hold
    And I attempt to post the normal withdrawal
    Then the withdrawal fails with "TransactionNotPending"
    And the withdrawal hold has 1 row, all "voided"
    And the normal account balance is 5000
    And the normal account available balance is 5000

  @api
  Scenario: Voiding a normal-account withdrawal hold TigerBeetle expired before the poller succeeds
    Given a normal account exists for holder "nwd-uma-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 2000 paisa from the normal account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And the poller has not yet recorded the expiry of the withdrawal hold
    And I void the normal withdrawal
    Then the withdrawal is "voided"
    And the withdrawal hold has 1 row, all "voided"
    And the normal account balance is 5000
    And the normal account available balance is 5000

  @api
  Scenario: A normal-account withdrawal stores and returns a bank account destination
    Given a normal account exists for holder "nwd-fay-01"
    And the normal account has balance 5000
    When I withdraw 1000 paisa from the normal account to IFSC "HDFC0009999" account "XXXXXX1234"
    Then the withdrawal is "settled"
    And the withdrawal's destination is IFSC "HDFC0009999" account "XXXXXX1234"

  @api
  Scenario: A pending normal-account withdrawal keeps its VPA destination when posted
    Given a normal account exists for holder "nwd-gus-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 1000 paisa from the normal account to VPA "holder@okbank"
    Then the withdrawal's destination is VPA "holder@okbank"
    When I post the normal withdrawal
    Then the withdrawal is "settled"
    And the withdrawal's destination is VPA "holder@okbank"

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
      | as a hold | place a hold to withdraw |

  @api
  Scenario: A normal-account withdrawal made at once that names a timeout is refused
    Given a normal account exists for holder "nwd-wes-01"
    And the normal account has balance 5000
    When I attempt to withdraw 1000 paisa from the normal account with timeout 60 seconds
    Then the withdrawal fails with "Validation"
    And the error message contains "only valid when pending=true"
    And the normal account balance is 5000

  @api
  Scenario: A normal-account withdrawal larger than what the account can give now is refused with what is available
    Given a normal account exists for holder "nwd-ivy-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 4000 paisa from the normal account
    And I attempt to withdraw 2000 paisa from the normal account
    Then the withdrawal fails with "InsufficientFunds"
    And the error message contains "available 1000"
    And the normal account balance is 5000

  @api
  Scenario: A pending normal-account withdrawal can't be spent by a transfer
    Given a normal account exists for holder "nwd-jay-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "nwd-jay-01" with origin IFSC "HDFC0053010" and account number "9053010001"
    When I place a hold to withdraw 4000 paisa from the normal account
    And I attempt to transfer 2000 paisa from the normal account to the PB account
    Then the transfer fails with "InsufficientFunds"
    And the normal account available balance is 1000

  @api
  Scenario: A replayed normal-account withdrawal returns the same withdrawal
    Given a normal account exists for holder "nwd-kit-01"
    And the normal account has balance 5000
    When I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-kit-1"
    And I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-kit-1"
    Then the replay returned the same withdrawal
    And the normal account balance is 4000

  # A replay returns the first withdrawal as it is now.
  @api
  Scenario: A replayed normal-account withdrawal hold that was posted returns it settled
    Given a normal account exists for holder "nwd-xan-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 1000 paisa from the normal account with idempotency key "nwd-key-xan-1"
    And I post the normal withdrawal
    And I place a hold to withdraw 1000 paisa from the normal account with idempotency key "nwd-key-xan-1"
    Then the replay returned the same withdrawal
    And the withdrawal is "settled"
    And the normal account balance is 4000
    And the normal account pending debits are 0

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

  @api
  Scenario Outline: A normal-account withdrawal hold when the account is <status>
    Given a normal account exists for holder "nwd-ned-01"
    And the normal account has balance 5000
    When I set the normal account status to "<status>"
    And I attempt to place a hold to withdraw 1000 paisa from the normal account
    Then the operation is <result>

    Examples:
      | status   | result  |
      | active   | allowed |
      | settling | allowed |
      | frozen   | refused |

  @api
  Scenario Outline: A pending normal-account withdrawal on a <status> account can be <done>
    Given a normal account exists for holder "nwd-oli-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 1000 paisa from the normal account
    And I set the normal account status to "<status>"
    And I attempt to <action> the normal withdrawal
    Then the operation is allowed
    And the withdrawal is "<result>"
    And the normal account balance is <balance>
    And the normal account available balance is <balance>

    Examples:
      | status   | action | done   | result  | balance |
      | settling | post   | posted | settled | 4000    |
      | frozen   | post   | posted | settled | 4000    |
      | frozen   | void   | voided | voided  | 5000    |

  # The close rules refuse to close an account with a hold (below), so this
  # account is closed in PG directly, like one closed before the rules.
  @api
  Scenario Outline: A pending normal-account withdrawal on an account closed before the close rules can't be <done>
    Given a normal account exists for holder "nwd-pam-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 1000 paisa from the normal account
    And the normal account's status is set to "closed" directly in the database
    And I attempt to <action> the normal withdrawal
    Then the operation is refused
    And the withdrawal hold has 1 row, all "pending"

    Examples:
      | action | done   |
      | post   | posted |
      | void   | voided |

  # A hold's money stays in the account until the hold is posted, so the
  # account isn't empty while it is pending.
  @api
  Scenario: A normal account with a pending withdrawal can't be closed until the withdrawal is posted
    Given a normal account exists for holder "nwd-vic-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 5000 paisa from the normal account
    And I try to set the normal account status to "closed"
    Then the operation fails with "AccountNotEmpty"
    And the normal account status is "active"
    When I post the normal withdrawal
    And I try to set the normal account status to "closed"
    Then the account status should be "closed"

  @api
  Scenario: A normal-account withdrawal can't be posted through the PB withdrawal endpoint
    Given a normal account exists for holder "nwd-quy-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 1000 paisa from the normal account
    And I attempt to post the normal withdrawal through the PB withdrawal endpoint
    Then the withdrawal fails with "TransactionNotFound"
    And the normal account pending debits are 1000
