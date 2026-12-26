Feature: Transfers from a PB account to a normal account
  A PB account sends money from the pool the caller picks to any normal
  account, at once or behind a hold that is posted or voided later.

  @api
  Scenario: A transfer from the self pool to a normal account is made at once
    Given a normal account exists for holder "pbt-ann-01"
    And a "health" account exists for holder "pbt-ann-01" with origin IFSC "HDFC0081001" and account number "9081001001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I transfer 2000 paisa from the PB account's self pool to the normal account
    Then the transfer to the normal account is "posted"
    And the transfer to the normal account came from the self pool
    And both legs of the transfer to the normal account record its TigerBeetle transfer
    And the self contribution should be 3000
    And the normal account balance is 2000
    And the PB account's transactions show the transfer to the normal account as outbound and "posted"
    And the normal account's transactions show the transfer to the normal account as inbound and "posted"

  @api
  Scenario: Repeated partial transfers from the others pool to a normal account, with a category on both legs
    Given a normal account exists for holder "pbt-ben-01"
    And a "health" account exists for holder "pbt-ben-01" with origin IFSC "HDFC0081002" and account number "9081002001"
    And the account has 1000 in self-pool and 5000 in others-pool
    When I transfer 1500 paisa from the PB account's others pool to the normal account with category "reimbursement"
    Then the transfer to the normal account has category "reimbursement"
    And both legs of the transfer to the normal account have category "reimbursement"
    When I transfer 2500 paisa from the PB account's others pool to the normal account
    Then the transfer to the normal account is "posted"
    And the transfer to the normal account came from the others pool
    And the others contribution should be 1000
    And the self contribution should be 1000
    And the normal account balance is 4000

  @api
  Scenario: A pending transfer to a normal account holds the money until it is posted
    Given a normal account exists for holder "pbt-cat-01"
    And a "health" account exists for holder "pbt-cat-01" with origin IFSC "HDFC0081003" and account number "9081003001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account
    Then the transfer to the normal account is "pending"
    And both legs of the transfer to the normal account record its TigerBeetle transfer
    And the others contribution should be 5000
    And the pending debits from others should be 2000
    And the available others should be 3000
    And the normal account balance is 0
    When I post the transfer to the normal account
    Then the transfer to the normal account is "posted"
    And the others contribution should be 3000
    And the available others should be 3000
    And the normal account balance is 2000
    When I post the transfer to the normal account
    Then the transfer to the normal account is "posted"
    When I attempt to void the transfer to the normal account
    Then the transfer fails with "TransactionNotPending"

  @api
  Scenario: A voided pending transfer to a normal account gives the money back
    Given a normal account exists for holder "pbt-dan-01"
    And a "health" account exists for holder "pbt-dan-01" with origin IFSC "HDFC0081004" and account number "9081004001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account
    And I void the transfer to the normal account
    Then the transfer to the normal account is "voided"
    And the available others should be 5000
    And the normal account balance is 0
    When I void the transfer to the normal account
    Then the transfer to the normal account is "voided"
    When I attempt to post the transfer to the normal account
    Then the transfer fails with "TransactionNotPending"

  @api
  Scenario: A pending transfer to a normal account that times out is voided
    Given a normal account exists for holder "pbt-eve-01"
    And a "health" account exists for holder "pbt-eve-01" with origin IFSC "HDFC0081005" and account number "9081005001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I attempt to post the transfer to the normal account
    Then the transfer fails with "TransactionNotPending"
    When I void the transfer to the normal account
    Then the transfer to the normal account is "voided"
    And the available others should be 5000
    And the normal account balance is 0

  # TigerBeetle expires a hold on its own. Until the poller records the
  # expiry both rows say pending, and a post or void learns of it from
  # TigerBeetle.
  @api
  Scenario: Posting a transfer to a normal account TigerBeetle expired before the poller is refused
    Given a normal account exists for holder "pbt-wes-01"
    And a "health" account exists for holder "pbt-wes-01" with origin IFSC "HDFC0081023" and account number "9081023001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And the poller has not yet recorded the expiry of the transfer to the normal account hold
    And I attempt to post the transfer to the normal account
    Then the transfer fails with "TransactionNotPending"
    And the transfer to the normal account hold has 2 rows, all "voided"
    And the available others should be 5000
    And the normal account balance is 0

  @api
  Scenario: Voiding a transfer to a normal account TigerBeetle expired before the poller succeeds
    Given a normal account exists for holder "pbt-xia-01"
    And a "health" account exists for holder "pbt-xia-01" with origin IFSC "HDFC0081024" and account number "9081024001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And the poller has not yet recorded the expiry of the transfer to the normal account hold
    And I void the transfer to the normal account
    Then the transfer to the normal account is "voided"
    And the transfer to the normal account hold has 2 rows, all "voided"
    And the available others should be 5000
    And the normal account balance is 0

  @api
  Scenario: The timeout poller records a transfer to a normal account TigerBeetle posted as posted
    Given a normal account exists for holder "pbt-fay-01"
    And a "health" account exists for holder "pbt-fay-01" with origin IFSC "HDFC0081006" and account number "9081006001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account
    And I post the transfer to the normal account
    And the transfer to the normal account hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the transfer to the normal account hold has 2 rows, all "posted"
    And the normal account balance is 2000

  @api
  Scenario: A transfer to a normal account larger than what the pool can give now is refused with what is available
    Given a normal account exists for holder "pbt-gus-01"
    And a "health" account exists for holder "pbt-gus-01" with origin IFSC "HDFC0081007" and account number "9081007001"
    And the account has 5000 in self-pool and 1500 in others-pool
    When I place a hold to transfer 1000 paisa from the PB account's others pool to the normal account
    And I attempt to transfer 1000 paisa from the PB account's others pool to the normal account
    Then the transfer fails with "InsufficientFunds"
    And the error message contains "available 500"
    And the self contribution should be 5000
    And the normal account balance is 0

  @api
  Scenario: A pending transfer to a normal account can't be spent by a payment
    Given a normal account exists for holder "pbt-hal-01"
    And a "health" account exists for holder "pbt-hal-01" with origin IFSC "HDFC0081008" and account number "9081008001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 4000 paisa from the PB account's others pool to the normal account
    And I attempt to pay 2000 to merchant "HOSP61" with MCC "8062" described as "after a transfer hold"
    Then the payment should be rejected as insufficient funds
    And the available others should be 1000

  @api
  Scenario: Concurrent transfers to a normal account that together exceed the pool: the ones that don't fit are refused
    Given a normal account exists for holder "pbt-ivy-01"
    And a "health" account exists for holder "pbt-ivy-01" with origin IFSC "HDFC0081009" and account number "9081009001"
    And the account has 0 in self-pool and 5000 in others-pool
    When 3 concurrent transfers of 2000 paisa from the PB account's others pool to the normal account are attempted
    Then 2 of the concurrent transfers to the normal account succeed
    And the other concurrent transfers to the normal account fail with "InsufficientFunds"
    And the others contribution should be 1000
    And the normal account balance is 4000

  @api
  Scenario: A replayed transfer to a normal account returns the same transfer
    Given a normal account exists for holder "pbt-jay-01"
    And a "health" account exists for holder "pbt-jay-01" with origin IFSC "HDFC0081010" and account number "9081010001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I transfer 1000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-jay-1"
    And I transfer 1000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-jay-1"
    Then the replay returned the same transfer to the normal account
    And the others contribution should be 4000
    And the normal account balance is 1000

  # The service has 10 database connections; 20 requests queue for them and
  # for the key's unique index. The pool holds less than two transfers, so a
  # request that checks what is available after the first one's transfer
  # landed fails the balance check, looks its key up again and replays too.
  @api
  Scenario: More concurrent same-key transfers to a normal account than database connections make one transfer
    Given a normal account exists for holder "pbt-uma-01"
    And a "health" account exists for holder "pbt-uma-01" with origin IFSC "HDFC0081021" and account number "9081021001"
    And the account has 0 in self-pool and 5000 in others-pool
    When 20 concurrent transfers of 3000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-uma-1" are attempted
    Then all concurrent transfers to the normal account return one transfer
    And the others contribution should be 2000
    And the normal account balance is 3000

  @api
  Scenario Outline: A transfer to a normal account with a used idempotency key and a different <field> is refused
    Given a normal account exists for holder "pbt-kit-01"
    And a "health" account exists for holder "pbt-kit-01" with origin IFSC "HDFC0081011" and account number "9081011001"
    And the account has 5000 in self-pool and 5000 in others-pool
    When I transfer 1000 paisa from the PB account's others pool to the normal account with idempotency key "<key>"
    And <second request>
    Then the transfer fails with "IdempotencyKeyConflict"
    And the error message contains "<field> differs"
    And the others contribution should be 4000

    Examples:
      | field  | key           | second request                                                                                                     |
      | amount | pbt-key-kit-1 | I transfer 2000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-kit-1" |
      | pool   | pbt-key-kit-2 | I transfer 1000 paisa from the PB account's self pool to the normal account with idempotency key "pbt-key-kit-2"   |

  @api
  Scenario: A transfer to a normal account with a used idempotency key and a different destination is refused
    Given a normal account exists for holder "pbt-lou-01"
    And a "health" account exists for holder "pbt-lou-01" with origin IFSC "HDFC0081012" and account number "9081012001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I transfer 1000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-lou-1"
    And I switch the current normal account to a fresh holder "pbt-lou-02"
    And I transfer 1000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-lou-1"
    Then the transfer fails with "IdempotencyKeyConflict"
    And the error message contains "destination differs"

  @api
  Scenario: A transfer to a normal account with an idempotency key a payment used is refused
    Given a normal account exists for holder "pbt-max-01"
    And a "health" account exists for holder "pbt-max-01" with origin IFSC "HDFC0081013" and account number "9081013001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I pay 1000 to merchant "HOSP61" with MCC "8062" described as "keyed payment" with idempotency key "pbt-key-max-1"
    And I transfer 1000 paisa from the PB account's self pool to the normal account with idempotency key "pbt-key-max-1"
    Then the transfer fails with "IdempotencyKeyConflict"
    And the error message contains "operation differs"
    And the normal account balance is 0

  @api
  Scenario Outline: A transfer to a normal account when the <side> account is <status>
    Given a normal account exists for holder "pbt-ned-01"
    And a "health" account exists for holder "pbt-ned-01" with origin IFSC "HDFC0081014" and account number "9081014001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I set the <side> account status to "<status>"
    And I attempt to transfer 1000 paisa from the PB account's others pool to the normal account
    Then the operation is <result>

    Examples:
      | side   | status   | result  |
      | PB     | settling | allowed |
      | PB     | frozen   | refused |
      | normal | settling | refused |
      | normal | frozen   | refused |

  @api
  Scenario Outline: Posting a pending transfer to a normal account when the <side> account is frozen
    Given a normal account exists for holder "pbt-oli-01"
    And a "health" account exists for holder "pbt-oli-01" with origin IFSC "HDFC0081015" and account number "9081015001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 1000 paisa from the PB account's others pool to the normal account
    And I set the <side> account status to "frozen"
    And I attempt to post the transfer to the normal account
    Then the operation is allowed

    Examples:
      | side   |
      | PB     |
      | normal |

  @api
  Scenario: Posting a pending transfer to a normal account closed before the close rules is refused
    Given a normal account exists for holder "pbt-pam-01"
    And a "health" account exists for holder "pbt-pam-01" with origin IFSC "HDFC0081016" and account number "9081016001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 1000 paisa from the PB account's others pool to the normal account
    And the normal account's status is set to "closed" directly in the database
    And I attempt to post the transfer to the normal account
    Then the operation is refused

  @api
  Scenario: A transfer to a normal account with a zero amount, an unknown pool or a missing account is refused
    Given a normal account exists for holder "pbt-quy-01"
    And a "health" account exists for holder "pbt-quy-01" with origin IFSC "HDFC0081017" and account number "9081017001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I attempt to transfer 0 paisa from the PB account's self pool to the normal account
    Then the transfer fails with "Validation"
    And the error message contains "amount"
    When I attempt to place a hold to transfer 0 paisa from the PB account's self pool to the normal account
    Then the transfer fails with "Validation"
    And the error message contains "amount"
    When I attempt to transfer 1000 paisa from the PB account's "both" pool to the normal account
    Then the transfer fails with "Validation"
    And the error message contains "pool"
    When I attempt to transfer 1000 paisa from the PB account's self pool to a normal account that doesn't exist
    Then the transfer fails with "AccountNotFound"
    And the self contribution should be 5000

  @api
  Scenario: A transfer to a normal account with a timeout of 0 seconds, or a timeout without a hold, is refused
    Given a normal account exists for holder "pbt-vic-01"
    And a "health" account exists for holder "pbt-vic-01" with origin IFSC "HDFC0081022" and account number "9081022001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I attempt to place a hold to transfer 1000 paisa from the PB account's others pool to the normal account with timeout 0 seconds
    Then the transfer fails with "Validation"
    And the error message contains "timeout_seconds"
    When I attempt to transfer 1000 paisa from the PB account's others pool to the normal account with timeout 60 seconds
    Then the transfer fails with "Validation"
    And the error message contains "timeout_seconds"
    And the available others should be 5000

  @api
  Scenario: The normal-account transfer endpoints refuse a pending transfer to a normal account
    Given a normal account exists for holder "pbt-ray-01"
    And a "health" account exists for holder "pbt-ray-01" with origin IFSC "HDFC0081018" and account number "9081018001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account
    And I attempt to post the transfer to the normal account through the normal-account transfer endpoints
    Then the transfer fails with "TransactionNotFound"
    When I attempt to void the transfer to the normal account through the normal-account transfer endpoints
    Then the transfer fails with "TransactionNotFound"
    When I attempt to post the transfer to the normal account through the normal-account transfer endpoint on the PB account
    Then the transfer fails with "TransactionNotFound"
    And the transfer to the normal account hold has 2 rows, all "pending"

  @api
  Scenario: A transfer to a normal account can't be reversed
    Given a normal account exists for holder "pbt-sue-01"
    And a "health" account exists for holder "pbt-sue-01" with origin IFSC "HDFC0081019" and account number "9081019001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I transfer 2000 paisa from the PB account's others pool to the normal account
    And I attempt to reverse the transfer to the normal account through the normal-account transfer endpoints
    Then the reversal fails with "TransferNotReversible" reason "wrong_type"
    And the normal account balance is 2000
    And the others contribution should be 3000

  @api
  Scenario: A deposit can't be posted as a transfer to a normal account
    Given a normal account exists for holder "pbt-tom-01"
    And a "health" account exists for holder "pbt-tom-01" with origin IFSC "HDFC0081020" and account number "9081020001"
    When I create a pending deposit of 5000 from IFSC "HDFC0081020" account "9081020001"
    And I attempt to post the last deposit as a transfer to the normal account
    Then the transfer fails with "TransactionNotFound"
